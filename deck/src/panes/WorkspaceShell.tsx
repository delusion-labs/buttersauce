import React, { Suspense, useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  Activity,
  BookOpen,
  Camera,
  ChevronDown,
  Compass,
  Contrast,
  Cpu,
  ExternalLink,
  GitCompare,
  Layers,
  Lock,
  Map,
  Maximize2,
  MessageSquare,
  Minimize2,
  Minus,
  Moon,
  Network,
  PanelLeft,
  Radio,
  Search,
  Settings,
  ShieldCheck,
  Sparkles,
  Sun,
  Workflow,
  X,
} from "lucide-react";
import { CommandPalette, type PaletteCommand } from "../components/CommandPalette";
import { FirstRunWizard } from "../components/FirstRunWizard";
import { SetupWizardModal, type OperatorProfileData } from "../components/SetupWizardModal";
import {
  WorkspaceEmbedContext,
  type WorkspaceViewId,
} from "../components/WorkspaceContext";
import { shouldAutoShowWizard } from "../settings-helpers";
import {
  AUTONOMY_MODES,
  computeProposalRemaining,
  formatThemeLabel,
  getAutonomyMeta,
  nextDeckTheme,
  normalizeAutonomyMode,
  type AutonomyModeId,
  type AutonomyProposalData,
  type DeckTheme,
} from "../autonomy-helpers";
import { AssistantView } from "./AssistantView";

const ActivityPane = React.lazy(() =>
  import("./ActivityPane").then((m) => ({ default: m.ActivityPane }))
);
const MemoryGraphPane = React.lazy(() =>
  import("./MemoryGraphPane").then((m) => ({ default: m.MemoryGraphPane }))
);
const CodeDiffPane = React.lazy(() =>
  import("./CodeDiffPane").then((m) => ({ default: m.CodeDiffPane }))
);
const ResearchPane = React.lazy(() =>
  import("./ResearchPane").then((m) => ({ default: m.ResearchPane }))
);
const SkyHubPane = React.lazy(() =>
  import("./SkyHubPane").then((m) => ({ default: m.SkyHubPane }))
);
const GeoMapPane = React.lazy(() =>
  import("./GeoMapPane").then((m) => ({ default: m.GeoMapPane }))
);
const VisionCamPane = React.lazy(() =>
  import("./VisionCamPane").then((m) => ({ default: m.VisionCamPane }))
);
const LifeOpsPane = React.lazy(() =>
  import("./LifeOpsPane").then((m) => ({ default: m.LifeOpsPane }))
);
const LabBenchPane = React.lazy(() =>
  import("./LabBenchPane").then((m) => ({ default: m.LabBenchPane }))
);
const SettingsPane = React.lazy(() =>
  import("./SettingsPane").then((m) => ({ default: m.SettingsPane }))
);
const MissionsPane = React.lazy(() =>
  import("./MissionsPane").then((m) => ({ default: m.MissionsPane }))
);
const StudioPane = React.lazy(() =>
  import("./StudioPane").then((m) => ({ default: m.StudioPane }))
);

interface NavEntry {
  id: WorkspaceViewId;
  label: string;
  section: "core" | "modules";
  shortcut?: string;
  popoutCmd?: "hud_open_role" | "open_activity";
  icon: React.ReactNode;
}

const NAV_ITEMS: NavEntry[] = [
  { id: "assistant", label: "Assistant", section: "core", shortcut: "1", icon: <MessageSquare size={15} className="ws-nav-icon" /> },
  { id: "missions", label: "Missions", section: "core", shortcut: "2", icon: <Workflow size={15} className="ws-nav-icon" /> },
  { id: "code_diff", label: "Code Diff", section: "core", shortcut: "3", popoutCmd: "hud_open_role", icon: <GitCompare size={15} className="ws-nav-icon" /> },
  { id: "activity", label: "Activity", section: "core", shortcut: "4", popoutCmd: "open_activity", icon: <Activity size={15} className="ws-nav-icon" /> },
  { id: "memory_graph", label: "Memory", section: "core", shortcut: "5", popoutCmd: "hud_open_role", icon: <Network size={15} className="ws-nav-icon" /> },
  { id: "research", label: "Research", section: "core", shortcut: "6", popoutCmd: "hud_open_role", icon: <BookOpen size={15} className="ws-nav-icon" /> },
  { id: "studio", label: "Studio", section: "core", shortcut: "7", icon: <Sparkles size={15} className="ws-nav-icon" /> },
  { id: "sky_hub", label: "Sky Hub", section: "modules", popoutCmd: "hud_open_role", icon: <Compass size={15} className="ws-nav-icon" /> },
  { id: "geo_map", label: "Geo Map", section: "modules", popoutCmd: "hud_open_role", icon: <Map size={15} className="ws-nav-icon" /> },
  { id: "vision_cam", label: "Vision", section: "core", popoutCmd: "hud_open_role", icon: <Camera size={15} className="ws-nav-icon" /> },
  { id: "life_ops", label: "Life Ops", section: "modules", popoutCmd: "hud_open_role", icon: <Layers size={15} className="ws-nav-icon" /> },
  { id: "lab_bench", label: "Lab Bench", section: "modules", popoutCmd: "hud_open_role", icon: <Cpu size={15} className="ws-nav-icon" /> },
];

function nowClock(): string {
  return new Date().toLocaleTimeString("en-GB", { hour12: false });
}

export function WorkspaceShell() {
  const [activeView, setActiveView] = useState<WorkspaceViewId>("assistant");
  const [profileMode, setProfileMode] = useState<"core" | "full">("core");
  const [enabledModules, setEnabledModules] = useState<string[]>([]);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [autonomyMenuOpen, setAutonomyMenuOpen] = useState(false);
  const [showSetup, setShowSetup] = useState(false);
  const [showFirstRunWizard, setShowFirstRunWizard] = useState(false);
  const [maximized, setMaximized] = useState(false);

  const [theme, setTheme] = useState<DeckTheme>(() => {
    try {
      const saved = window.localStorage.getItem("buttersauce.theme");
      if (saved === "light" || saved === "high-contrast" || saved === "graphite") {
        return saved;
      }
      return "graphite";
    } catch {
      return "graphite";
    }
  });

  // Shared live Hive telemetry + Autonomy state (stays active across ALL 10 views!)
  const [offline, setOffline] = useState(false);
  const [offlineDiag, setOfflineDiag] = useState("");
  const [refreshing, setRefreshing] = useState(false);
  const [lastSyncTs, setLastSyncTs] = useState("—");
  const [localOnly, setLocalOnly] = useState(false);
  const [localWarmup, setLocalWarmup] = useState<{ state: string; model: string | null }>({
    state: "idle",
    model: null,
  });
  const [telemetryRaw, setTelemetryRaw] = useState<Record<string, unknown> | null>(null);

  const [autonomyMode, setAutonomyMode] = useState<AutonomyModeId>("ask_first");
  const [activeProposal, setActiveProposal] = useState<AutonomyProposalData | null>(null);
  const [proposalBusy, setProposalBusy] = useState(false);
  const [nowTick, setNowTick] = useState(() => Date.now());

  const applyTheme = useCallback((next: DeckTheme) => {
    setTheme(next);
    document.documentElement.dataset.theme = next;
    document.documentElement.style.colorScheme = next === "light" ? "light" : "dark";
    try {
      window.localStorage.setItem("buttersauce.theme", next);
    } catch {
      // ignore storage errors
    }
  }, []);

  const cycleTheme = useCallback(() => {
    applyTheme(nextDeckTheme(theme));
  }, [applyTheme, theme]);

  const pollWorkspaceStatus = useCallback(async (manual = false) => {
    if (manual) setRefreshing(true);
    try {
      const data = await invoke<Record<string, unknown>>("dock_telemetry");
      setTelemetryRaw(data);
      const rawWarmup = data?.local_model_status as Record<string, unknown> | undefined;
      setLocalWarmup(
        rawWarmup && typeof rawWarmup.state === "string"
          ? {
              state: rawWarmup.state,
              model: typeof rawWarmup.model === "string" ? rawWarmup.model : null,
            }
          : { state: "idle", model: null }
      );
      setLocalOnly(Boolean(data?.local_only));
      const aut = data?.autonomy as Record<string, unknown> | undefined;
      if (aut && typeof aut === "object") {
        setAutonomyMode(normalizeAutonomyMode(aut.mode));
        setActiveProposal((aut.active_proposal as AutonomyProposalData | null) ?? null);
      }
      setOffline(false);
      setOfflineDiag("");
      setLastSyncTs(nowClock());
    } catch (err) {
      setOffline(true);
      setOfflineDiag(String(err));
      setTelemetryRaw(null);
    } finally {
      if (manual) setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    void pollWorkspaceStatus(false);
    const id = window.setInterval(() => {
      void pollWorkspaceStatus(false);
    }, 3500);
    return () => window.clearInterval(id);
  }, [pollWorkspaceStatus]);

  // Listen for live autonomy updates over SSE buttersauce-core
  useEffect(() => {
    let disposed = false;
    let unsub: (() => void) | null = null;
    void (async () => {
      unsub = await listen<Record<string, unknown>>("buttersauce-core", (ev) => {
        if (disposed) return;
        const raw = ev.payload ?? {};
        const data = (
          raw.data && typeof raw.data === "object" ? raw.data : raw
        ) as Record<string, unknown>;
        const tr = data.trace as Record<string, unknown> | undefined;
        if (tr && tr.tool === "autonomy_update" && typeof tr.summary === "string") {
          try {
            const parsed = JSON.parse(tr.summary) as Record<string, unknown>;
            setAutonomyMode(normalizeAutonomyMode(parsed.mode));
            setActiveProposal((parsed.active_proposal as AutonomyProposalData | null) ?? null);
          } catch {
            // ignore malformed summary
          }
        }
      });
    })();
    return () => {
      disposed = true;
      unsub?.();
    };
  }, []);

  // Tick TTL bar while an Ask-First proposal is active
  useEffect(() => {
    if (!activeProposal) return;
    const t = window.setInterval(() => setNowTick(Date.now()), 500);
    return () => window.clearInterval(t);
  }, [activeProposal]);

  useEffect(() => {
    let active = true;
    void (async () => {
      try {
        const res = await invoke<{ profile?: string; enabled_modules?: string[] }>(
          "workspace_profile"
        );
        if (!active || !res) return;
        setProfileMode(res.profile === "full" ? "full" : "core");
        setEnabledModules(Array.isArray(res.enabled_modules) ? res.enabled_modules : []);
      } catch {
        // default to core profile
      }
      try {
        const ws = await invoke<{
          ok?: boolean;
          persisted?: boolean;
          profile?: string;
          enabled_modules?: string[];
        }>("hive_settings_workstation_get");
        if (!active || !ws || !ws.persisted) return;
        setProfileMode(ws.profile === "full" ? "full" : "core");
        setEnabledModules(Array.isArray(ws.enabled_modules) ? ws.enabled_modules : []);
      } catch {
        // Hive offline or endpoint unavailable — keep workspace_profile fallback
      }
    })();
    return () => {
      active = false;
    };
  }, []);

  const selectAutonomyMode = useCallback(async (mode: AutonomyModeId) => {
    setAutonomyMenuOpen(false);
    setAutonomyMode(mode);
    try {
      const res = await invoke<Record<string, unknown>>("hive_autonomy_set_mode", { mode });
      if (res && typeof res.mode === "string") {
        setAutonomyMode(normalizeAutonomyMode(res.mode));
        setActiveProposal((res.active_proposal as AutonomyProposalData | null) ?? null);
      }
    } catch (err) {
      console.error("[workspace] hive_autonomy_set_mode failed:", err);
      void pollWorkspaceStatus(false);
    }
  }, [pollWorkspaceStatus]);

  const actOnProposal = useCallback(
    async (action: "accept" | "later" | "dismiss") => {
      if (!activeProposal || proposalBusy) return;
      setProposalBusy(true);
      try {
        await invoke("hive_autonomy_proposal_action", {
          action,
          proposalId: activeProposal.id,
        });
        const acceptedOffer =
          action === "accept"
            ? `${activeProposal.title}: ${activeProposal.offer}`
            : null;
        setActiveProposal(null);
        if (acceptedOffer) {
          setActiveView("assistant");
          await invoke("buttersauce_control", {
            action: "ask",
            args: { text: acceptedOffer },
          });
        }
        void pollWorkspaceStatus(false);
      } catch (err) {
        console.error("[workspace] proposal action failed:", err);
      } finally {
        setProposalBusy(false);
      }
    },
    [activeProposal, proposalBusy, pollWorkspaceStatus]
  );

  const popOutView = useCallback(async (view: WorkspaceViewId) => {
    if (view === "assistant") return;
    const item = NAV_ITEMS.find((n) => n.id === view);
    try {
      if (item?.popoutCmd === "open_activity") {
        await invoke("open_activity");
      } else {
        await invoke("hud_open_role", { role: view });
      }
    } catch (err) {
      console.error("[workspace] popOutView failed:", err);
    }
  }, []);

  // Global keyboard shortcuts: Ctrl+K palette, Ctrl+B sidebar, Ctrl+1..5 core views
  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "k") {
        ev.preventDefault();
        setPaletteOpen((open) => !open);
      } else if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "b") {
        ev.preventDefault();
        setSidebarCollapsed((c) => !c);
      } else if ((ev.ctrlKey || ev.metaKey) && ["1", "2", "3", "4", "5"].includes(ev.key)) {
        const target = NAV_ITEMS.find((n) => n.shortcut === ev.key);
        if (target) {
          ev.preventDefault();
          setActiveView(target.id);
        }
      } else if (ev.key === "Escape" && autonomyMenuOpen) {
        setAutonomyMenuOpen(false);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [autonomyMenuOpen]);

  const visibleNavItems = useMemo(() => {
    return NAV_ITEMS.filter((item) => {
      if (item.section === "core") return true;
      return profileMode === "full" || enabledModules.includes(item.id);
    });
  }, [profileMode, enabledModules]);

  useEffect(() => {
    if (activeView !== "settings" && !visibleNavItems.some((n) => n.id === activeView)) {
      setActiveView("assistant");
    }
  }, [visibleNavItems, activeView]);

  const activeNav = useMemo(() => {
    if (activeView === "settings") {
      return {
        id: "settings" as WorkspaceViewId,
        label: "Settings",
        section: "core" as const,
        icon: <Settings size={15} className="ws-nav-icon" />,
      };
    }
    return visibleNavItems.find((n) => n.id === activeView) ?? NAV_ITEMS[0];
  }, [visibleNavItems, activeView]);

  // Check if first-run wizard should appear automatically when unconfigured
  useEffect(() => {
    let active = true;
    void (async () => {
      try {
        const completed = window.localStorage.getItem("buttersauce.wizard.completed") === "1";
        if (completed) return;
        const [modelsRes, keysRes] = await Promise.all([
          invoke<{ onboarded_models?: boolean; providers?: unknown[] }>("hive_settings_models_get"),
          invoke<{ keys?: unknown[] }>("hive_settings_keys_get"),
        ]);
        if (!active) return;
        const onboarded = Boolean(modelsRes?.onboarded_models);
        const kCount = Array.isArray(keysRes?.keys) ? keysRes.keys.length : 0;
        if (shouldAutoShowWizard(onboarded ? 1 : 0, kCount, completed)) {
          setShowFirstRunWizard(true);
        }
      } catch {
        // Hive offline — do not block with wizard
      }
    })();
    return () => {
      active = false;
    };
  }, []);

  const paletteCommands: PaletteCommand[] = useMemo(() => {
    const navCmds: PaletteCommand[] = visibleNavItems.map((item) => ({
      id: `nav-${item.id}`,
      group: "Navigation",
      label: `Go to ${item.label}`,
      keywords: `${item.id} ${item.section}`,
      hint: item.shortcut ? `Ctrl+${item.shortcut}` : undefined,
      icon: item.icon,
      onSelect: () => setActiveView(item.id),
    }));

    const autonomyCmds: PaletteCommand[] = AUTONOMY_MODES.map((m) => ({
      id: `autonomy-${m.id}`,
      group: "Actions",
      label: `Autonomy: ${m.label}`,
      keywords: `autonomy mode voice ambient ${m.id} ${m.shortDesc}`,
      hint: autonomyMode === m.id ? "Active" : undefined,
      icon: <Radio size={14} />,
      onSelect: () => void selectAutonomyMode(m.id),
    }));

    const themeCmds: PaletteCommand[] = [
      {
        id: "theme-graphite",
        group: "Actions",
        label: "Theme: Graphite (Dark)",
        keywords: "theme appearance dark graphite",
        hint: theme === "graphite" ? "Active" : undefined,
        icon: <Moon size={14} />,
        onSelect: () => applyTheme("graphite"),
      },
      {
        id: "theme-light",
        group: "Actions",
        label: "Theme: Light (Alabaster)",
        keywords: "theme appearance light white day",
        hint: theme === "light" ? "Active" : undefined,
        icon: <Sun size={14} />,
        onSelect: () => applyTheme("light"),
      },
      {
        id: "theme-hc",
        group: "Actions",
        label: "Theme: High Contrast",
        keywords: "theme appearance high contrast accessibility",
        hint: theme === "high-contrast" ? "Active" : undefined,
        icon: <Contrast size={14} />,
        onSelect: () => applyTheme("high-contrast"),
      },
    ];

    const actions: PaletteCommand[] = [
      ...(activeView !== "assistant" && activeView !== "settings"
        ? [
            {
              id: "popout-current",
              group: "Actions" as const,
              label: `Pop Out ${activeNav.label} Window`,
              keywords: "window detach external popout",
              hint: "Window",
              icon: <ExternalLink size={14} />,
              onSelect: () => void popOutView(activeView),
            },
          ]
        : []),
      {
        id: "toggle-sidebar",
        group: "Actions",
        label: sidebarCollapsed ? "Expand Sidebar" : "Collapse Sidebar",
        keywords: "sidebar navigation panel",
        hint: "Ctrl+B",
        icon: <PanelLeft size={14} />,
        onSelect: () => setSidebarCollapsed((c) => !c),
      },
      ...autonomyCmds,
      ...themeCmds,
      {
        id: "open-settings",
        group: "Actions",
        label: "Open Settings (Models, Keys & MCP)",
        keywords: "settings models keys vault mcp connectors doctor",
        icon: <Settings size={14} />,
        onSelect: () => setActiveView("settings"),
      },
      {
        id: "open-first-run-wizard",
        group: "Actions",
        label: "Run First-Run Setup Wizard",
        keywords: "wizard onboarding setup ollama api key doctor",
        icon: <ShieldCheck size={14} />,
        onSelect: () => setShowFirstRunWizard(true),
      },
    ];
    return [...navCmds, ...actions];
  }, [
    activeNav.label,
    activeView,
    applyTheme,
    autonomyMode,
    popOutView,
    selectAutonomyMode,
    sidebarCollapsed,
    theme,
    visibleNavItems,
  ]);

  async function minimizeMain() {
    try {
      await getCurrentWindow().minimize();
    } catch {
      await invoke("dock_minimize");
    }
  }

  async function toggleMaxMain() {
    try {
      const next = await invoke<boolean>("dock_toggle_maximize");
      setMaximized(next);
    } catch {
      const win = getCurrentWindow();
      const isMax = await win.isMaximized();
      if (isMax) {
        await win.unmaximize();
        setMaximized(false);
      } else {
        await win.maximize();
        setMaximized(true);
      }
    }
  }

  async function closeMain() {
    try {
      await invoke("dock_hide");
    } catch {
      await getCurrentWindow().close();
    }
  }

  const embedCtx = useMemo(
    () => ({
      embedded: true,
      activeView,
      onNavigate: setActiveView,
      onPopOut: (v: WorkspaceViewId) => void popOutView(v),
    }),
    [activeView, popOutView]
  );

  const coreItems = visibleNavItems.filter((n) => n.section === "core");
  const moduleItems = visibleNavItems.filter((n) => n.section === "modules");
  const autonomyMeta = getAutonomyMeta(autonomyMode);
  const proposalTtl = computeProposalRemaining(activeProposal, nowTick);

  return (
    <div className="ws-shell" data-testid="workspace-shell">
      {/* Unified Titlebar */}
      <header className="ws-titlebar" data-testid="workspace-titlebar" data-tauri-drag-region>
        <div className="ws-titlebar-left" data-tauri-drag-region>
          <button
            type="button"
            data-testid="ws-sidebar-toggle"
            className="ws-icon-btn"
            onClick={() => setSidebarCollapsed((c) => !c)}
            aria-label={sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar"}
          >
            <PanelLeft size={15} />
          </button>
          <span className="ws-brand" data-tauri-drag-region>
            <span className="ws-brand-mark" aria-hidden="true" style={{ background: "transparent", border: "none", width: 18, height: 18 }}>
              <svg width="18" height="18" viewBox="0 0 256 256" fill="none">
                <defs>
                  <linearGradient id="bsTitleButter" x1="64" y1="48" x2="192" y2="216" gradientUnits="userSpaceOnUse">
                    <stop offset="0%" stopColor="#FFE066" />
                    <stop offset="52%" stopColor="#F5C032" />
                    <stop offset="100%" stopColor="#D9940B" />
                  </linearGradient>
                </defs>
                <rect x="8" y="8" width="240" height="240" rx="56" fill="#16181E" stroke="rgba(245,192,50,0.35)" strokeWidth="8" />
                <path
                  d="M74 60 H182 C194.15 60 204 69.85 204 82 V128 C204 140.15 194.15 150 182 150 H174 C166 150 164 155 164 162 V178 C164 186.84 156.84 194 148 194 C139.16 194 132 186.84 132 178 V158 C132 152 128 150 123 150 H117 C111 150 108 153 108 160 V192 C108 201.94 99.94 210 90 210 C80.06 210 72 201.94 72 192 V156 C72 151.5 69.5 150 66 150 C58.27 150 52 143.73 52 136 V82 C52 69.85 61.85 60 74 60 Z"
                  fill="url(#bsTitleButter)"
                />
                <circle cx="148" cy="212" r="8" fill="#E8A918" />
              </svg>
            </span>
            <span>Buttersauce</span>
          </span>
          <span className="ws-crumb-sep">/</span>
          <span className="ws-crumb-active" data-testid="ws-active-crumb">
            {activeNav.label}
          </span>
        </div>

        <button
          type="button"
          data-testid="ws-cmdk-trigger"
          className="ws-cmdk-trigger"
          onClick={() => setPaletteOpen(true)}
        >
          <span className="ws-cmdk-trigger-left">
            <Search size={13} />
            <span>Search views, autonomy, or theme…</span>
          </span>
          <span className="ws-kbd">Ctrl+K</span>
        </button>

        <div className="ws-titlebar-right">
          {/* Orthogonal 5-mode Autonomy Selector */}
          <div className="ws-autonomy-wrap">
            <button
              type="button"
              data-testid="ws-autonomy-trigger"
              className="ws-autonomy-btn"
              onClick={() => setAutonomyMenuOpen((o) => !o)}
              aria-expanded={autonomyMenuOpen}
              aria-label={`Autonomy mode: ${autonomyMeta.label}`}
            >
              <span
                className={`ws-status-dot ${
                  autonomyMeta.tone === "ok"
                    ? "ok"
                    : autonomyMeta.tone === "warn"
                      ? "warn"
                      : ""
                }`}
                style={
                  autonomyMeta.tone === "accent"
                    ? { background: "var(--accent)" }
                    : undefined
                }
              />
              <span>{autonomyMeta.label}</span>
              <ChevronDown size={11} style={{ color: "var(--text-muted)" }} />
            </button>
            {autonomyMenuOpen ? (
              <div className="ws-autonomy-popover" data-testid="ws-autonomy-popover" role="menu">
                {AUTONOMY_MODES.map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    data-testid={`ws-autonomy-opt-${m.id}`}
                    className={`ws-autonomy-opt${autonomyMode === m.id ? " active" : ""}`}
                    onClick={() => void selectAutonomyMode(m.id)}
                  >
                    <div className="ws-autonomy-opt-head">
                      <span>{m.label}</span>
                      {autonomyMode === m.id ? (
                        <span style={{ fontSize: 10, color: "var(--accent)" }}>Active</span>
                      ) : null}
                    </div>
                    <div className="ws-autonomy-opt-desc">{m.shortDesc}</div>
                  </button>
                ))}
              </div>
            ) : null}
          </div>

          {offline || localWarmup.state === "warming" ? (
            <span
              className={`ws-status-pill ${offline ? "error" : "warn"}`}
              data-testid="ws-header-status"
            >
              <span className={`ws-status-dot ${offline ? "error" : "warn"}`} />
              <span>
                {offline
                  ? "Offline"
                  : `Warming ${localWarmup.model ?? "model"}…`}
              </span>
            </span>
          ) : null}

          {activeView !== "assistant" ? (
            <button
              type="button"
              data-testid="ws-popout-btn"
              className="ws-icon-btn"
              onClick={() => void popOutView(activeView)}
              aria-label={`Pop out ${activeNav.label}`}
            >
              <ExternalLink size={14} />
            </button>
          ) : null}

          <div className="ws-chrome-group">
            <button
              type="button"
              data-testid="ws-win-min"
              className="ws-icon-btn"
              onClick={() => void minimizeMain()}
              aria-label="Minimize window"
            >
              <Minus size={14} />
            </button>
            <button
              type="button"
              data-testid="ws-win-max"
              className="ws-icon-btn"
              onClick={() => void toggleMaxMain()}
              aria-label={maximized ? "Restore window" : "Maximize window"}
            >
              {maximized ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
            </button>
            <button
              type="button"
              data-testid="ws-win-close"
              className="ws-icon-btn close"
              onClick={() => void closeMain()}
              aria-label="Close window"
            >
              <X size={14} />
            </button>
          </div>
        </div>
      </header>

      {/* Body: Collapsible Left Sidebar + Edge-to-Edge Main Stage */}
      <div className="ws-body">
        <aside
          className={`ws-sidebar${sidebarCollapsed ? " collapsed" : ""}`}
          data-testid="ws-sidebar"
          aria-label="Workspace Navigation"
        >
          <nav className="ws-nav-scroll">
            <div className="ws-nav-section-label">Workspace</div>
            {coreItems.map((item) => (
              <button
                key={item.id}
                type="button"
                data-testid={`ws-nav-${item.id}`}
                className={`ws-nav-item${activeView === item.id ? " active" : ""}`}
                onClick={() => setActiveView(item.id)}
                aria-current={activeView === item.id ? "page" : undefined}
              >
                <span className="ws-nav-item-left">
                  {item.icon}
                  <span className="ws-nav-label">{item.label}</span>
                </span>
              </button>
            ))}

            {moduleItems.length > 0 ? (
              <>
                <div className="ws-nav-divider" />
                <div className="ws-nav-section-label">Modules</div>
                {moduleItems.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    data-testid={`ws-nav-${item.id}`}
                    className={`ws-nav-item${activeView === item.id ? " active" : ""}`}
                    onClick={() => setActiveView(item.id)}
                    aria-current={activeView === item.id ? "page" : undefined}
                  >
                    <span className="ws-nav-item-left">
                      {item.icon}
                      <span className="ws-nav-label">{item.label}</span>
                    </span>
                  </button>
                ))}
              </>
            ) : null}
          </nav>

          {/* Compact single-row bottom status footer (Privacy Lock orthogonal to Autonomy) */}
          <div className="ws-sidebar-footer" data-testid="ws-sidebar-footer">
            <div className="ws-footer-row">
              <span style={{ display: "inline-flex", alignItems: "center", gap: 7, minWidth: 0 }}>
                <span className={`ws-status-dot ${offline ? "error" : "ok"}`} />
                <span className="ws-footer-text" style={{ fontSize: 12, color: "var(--text-secondary)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                  {offline ? "Offline" : localOnly ? "Local Only" : "Local Hive"}
                </span>
                {localOnly ? (
                  <Lock size={11} className="ws-footer-text" style={{ color: "var(--status-ok)", flexShrink: 0 }} aria-label="Local-only privacy lock active" />
                ) : (
                  <ShieldCheck size={11} className="ws-footer-text" style={{ color: "var(--text-muted)", flexShrink: 0 }} aria-label="Runtime healthy" />
                )}
              </span>
              <span className="ws-footer-btns">
                <button
                  type="button"
                  data-testid="ws-theme-toggle"
                  className="ws-icon-btn"
                  onClick={cycleTheme}
                  aria-label={`Theme: ${formatThemeLabel(theme)} (click to switch)`}
                >
                  {theme === "light" ? (
                    <Sun size={13} />
                  ) : theme === "high-contrast" ? (
                    <Contrast size={13} />
                  ) : (
                    <Moon size={13} />
                  )}
                </button>
                <button
                  type="button"
                  data-testid="ws-settings-btn"
                  className={`ws-icon-btn${activeView === "settings" ? " active" : ""}`}
                  onClick={() => setActiveView("settings")}
                  aria-label="Settings"
                >
                  <Settings size={13} />
                </button>
              </span>
            </div>
          </div>
        </aside>

        {/* Main Stage */}
        <main className="ws-stage" data-testid="ws-stage">
          {/* Non-blocking Ask-First Proposal Card (max 1 active, TTL decay bar) */}
          {activeProposal && !proposalTtl.expired ? (
            <div className="ws-proposal-card" data-testid="ws-proposal-card" role="dialog" aria-label="Ask-First Proposal">
              <div className="ws-proposal-head">
                <span>Ask-First · {activeProposal.source.replace(/_/g, " ")}</span>
                <span style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--text-muted)" }}>
                  {proposalTtl.remainingSecs}s
                </span>
              </div>
              <div className="ws-proposal-title">{activeProposal.title}</div>
              <div className="ws-proposal-offer">{activeProposal.offer}</div>
              <div className="ws-proposal-ttl-track">
                <div className="ws-proposal-ttl-bar" style={{ width: `${proposalTtl.pct}%` }} />
              </div>
              <div className="ws-proposal-actions">
                <div style={{ display: "inline-flex", gap: 6 }}>
                  <button
                    type="button"
                    data-testid="ws-proposal-yes"
                    className="hud-btn primary"
                    style={{ height: 26, padding: "0 11px", fontSize: 12 }}
                    disabled={proposalBusy}
                    onClick={() => void actOnProposal("accept")}
                  >
                    Yes
                  </button>
                  <button
                    type="button"
                    data-testid="ws-proposal-later"
                    className="hud-btn"
                    style={{ height: 26, padding: "0 10px", fontSize: 12 }}
                    disabled={proposalBusy}
                    onClick={() => void actOnProposal("later")}
                  >
                    Later
                  </button>
                  <button
                    type="button"
                    data-testid="ws-proposal-dismiss"
                    className="hud-btn"
                    style={{ height: 26, padding: "0 10px", fontSize: 12 }}
                    disabled={proposalBusy}
                    onClick={() => void actOnProposal("dismiss")}
                  >
                    Dismiss
                  </button>
                </div>
                <span style={{ fontFamily: "var(--font-mono)", fontSize: 10, color: "var(--text-muted)" }}>
                  {Math.round(activeProposal.confidence * 100)}% conf
                </span>
              </div>
            </div>
          ) : null}

          <WorkspaceEmbedContext.Provider value={embedCtx}>
            <div
              data-testid="assistant-keepalive"
              style={{ display: activeView === "assistant" ? "contents" : "none" }}
            >
              <AssistantView
                onNavigate={setActiveView}
                autonomyMode={autonomyMode}
                offline={offline}
                offlineDiag={offlineDiag}
                lastSyncTs={lastSyncTs}
                refreshing={refreshing}
                localWarmup={localWarmup}
                telemetryRaw={telemetryRaw}
                onRefresh={() => pollWorkspaceStatus(true)}
              />
            </div>
            {activeView === "assistant" ? null : (
              <Suspense
                fallback={
                  <div style={{ padding: 24, color: "var(--text-muted)", fontSize: 13 }}>
                    Loading {activeNav.label}…
                  </div>
                }
              >
                {activeView === "missions" ? <MissionsPane onNavigate={setActiveView} /> : null}
                {activeView === "activity" ? <ActivityPane /> : null}
                {activeView === "memory_graph" ? <MemoryGraphPane /> : null}
                {activeView === "code_diff" ? <CodeDiffPane /> : null}
                {activeView === "research" ? <ResearchPane /> : null}
                {activeView === "studio" ? <StudioPane /> : null}
                {activeView === "sky_hub" ? <SkyHubPane /> : null}
                {activeView === "geo_map" ? <GeoMapPane /> : null}
                {activeView === "vision_cam" ? <VisionCamPane /> : null}
                {activeView === "life_ops" ? <LifeOpsPane /> : null}
                {activeView === "lab_bench" ? <LabBenchPane /> : null}
                {activeView === "settings" ? (
                  <SettingsPane
                    onLaunchWizard={() => setShowFirstRunWizard(true)}
                    onOpenOperatorProfile={() => setShowSetup(true)}
                    onWorkstationChange={(profile, mods) => {
                      setProfileMode(profile);
                      setEnabledModules(mods);
                    }}
                    onOpenLifeOps={() => setActiveView("life_ops")}
                  />
                ) : null}
              </Suspense>
            )}
          </WorkspaceEmbedContext.Provider>
        </main>
      </div>

      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        commands={paletteCommands}
      />

      <FirstRunWizard
        open={showFirstRunWizard}
        onClose={() => setShowFirstRunWizard(false)}
        onCompleted={() => {
          setShowFirstRunWizard(false);
          setActiveView("assistant");
        }}
      />

      <SetupWizardModal
        open={showSetup}
        onClose={() => setShowSetup(false)}
        onSaved={(_p: OperatorProfileData) => {
          setShowSetup(false);
        }}
      />
    </div>
  );
}
