import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import QRCode from "qrcode";
import {
  AlertTriangle,
  AudioLines,
  Check,
  Copy,
  Maximize2,
  Minimize2,
  Minus,
  Pin,
  PinOff,
  QrCode,
  RefreshCw,
  Send,
  Settings,
  Square,
  Terminal,
  WifiOff,
  X,
} from "lucide-react";
import { ArcReactor } from "../components/ArcReactor";
import { SetupWizardModal, type OperatorProfileData } from "../components/SetupWizardModal";
import {
  buildDiagnosticExport,
  filterVisibleTraces,
  formatLogsForClipboard,
  formatToolSummary,
  nextLanguageLockCycle,
  summarizeMissions,
  summarizeTurnTelemetry,
  type McpServerEntry,
  type McpToolEntry,
  type MissionItem,
  type TelemetrySummary,
  type TraceEntry,
} from "../hud-helpers";
import {
  computeWaveformBars,
  formatDockEnum,
  formatLanguageLockLabel,
  formatVoiceFxLabel,
  normalizeRegistryRole,
  parseTelemetryMetrics,
  resolveDockCoreState,
  sanitizeDockError,
  type DockTelemetryMetrics,
} from "../dock-helpers";

type TraceRow = TraceEntry;

interface AudioDevice {
  name: string;
  description?: string;
}

interface PaneLauncherItem {
  role: string;
  label: string;
  title: string;
  command: "hud_open_role" | "open_activity";
}

const PANE_BUTTONS: PaneLauncherItem[] = [
  { role: "memory_graph", label: "MEM", title: "Memory Graph", command: "hud_open_role" },
  { role: "sky_hub", label: "SKY", title: "Sky Hub", command: "hud_open_role" },
  { role: "geo_map", label: "MAP", title: "Geo Map", command: "hud_open_role" },
  { role: "vision_cam", label: "CAM", title: "Vision Camera", command: "hud_open_role" },
  { role: "activity", label: "ACT", title: "Activity Feed", command: "open_activity" },
  { role: "life_ops", label: "LIFE", title: "Life Ops", command: "hud_open_role" },
  { role: "research", label: "RES", title: "Research", command: "hud_open_role" },
  { role: "code_diff", label: "DIFF", title: "Code Diff", command: "hud_open_role" },
  { role: "lab_bench", label: "LAB", title: "Lab Bench", command: "hud_open_role" },
];

const EMPTY_METRICS: DockTelemetryMetrics = parseTelemetryMetrics(null);

function nowClock(): string {
  return new Date().toLocaleTimeString("en-GB", { hour12: false });
}

export function CommandDock() {
  const waveCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const nextTraceIdRef = useRef(1);
  const traceEndRef = useRef<HTMLDivElement | null>(null);
  const askInputRef = useRef<HTMLInputElement | null>(null);
  const sseConnectedRef = useRef(false);

  const [askText, setAskText] = useState("");
  const [askBusy, setAskBusy] = useState(false);
  const [askInvalid, setAskInvalid] = useState(false);
  const [lastAskQuery, setLastAskQuery] = useState<string | null>(null);

  const [sessionOn, setSessionOn] = useState(false);
  const [cameraOn, setCameraOn] = useState(false);
  const [cloudOn, setCloudOn] = useState(false);

  const [offline, setOffline] = useState(false);
  const [degraded, setDegraded] = useState(false);
  const [sseConnected, setSseConnected] = useState(false);
  const [offlineDiag, setOfflineDiag] = useState<string>("");
  const [inlineErr, setInlineErr] = useState<{ summary: string; detail: string; retryable?: boolean } | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [lastSyncTs, setLastSyncTs] = useState<string>("—");

  const [rawVoiceMode, setRawVoiceMode] = useState<string>("idle");
  const [activeTool, setActiveTool] = useState(false);
  const [voiceRms, setVoiceRms] = useState(0);
  const [voiceWave, setVoiceWave] = useState<number[]>([]);
  const [throttled, setThrottled] = useState(false);
  const [localWarmup, setLocalWarmup] = useState<{ state: string; model: string | null }>({
    state: "idle",
    model: null,
  });
  const [waveResizeTick, setWaveResizeTick] = useState(0);

  const [metrics, setMetrics] = useState<DockTelemetryMetrics>(EMPTY_METRICS);
  const [openRoles, setOpenRoles] = useState<Set<string>>(() => new Set());
  const [fxMode, setFxMode] = useState<"daftpunk" | "natural">("natural");
  const [pinned, setPinned] = useState(true);
  const [maximized, setMaximized] = useState(false);

  const [showAudioPicker, setShowAudioPicker] = useState(false);
  const [sources, setSources] = useState<AudioDevice[]>([]);
  const [sinks, setSinks] = useState<AudioDevice[]>([]);
  const [selectedSrc, setSelectedSrc] = useState("");
  const [selectedSink, setSelectedSink] = useState("");
  const [audioStatus, setAudioStatus] = useState("");

  const [qrDataUrl, setQrDataUrl] = useState("");
  const [qrTargetUrl, setQrTargetUrl] = useState("");
  const [qrIsTailscale, setQrIsTailscale] = useState(false);
  const [showQr, setShowQr] = useState(false);

  const [inspectorMode, setInspectorMode] = useState(false);
  const [showSetup, setShowSetup] = useState(false);
  const [needsOnboarding, setNeedsOnboarding] = useState(false);
  const [operatorLabel, setOperatorLabel] = useState("");
  const [languageLock, setLanguageLock] = useState<string>("auto");
  const [copiedLogs, setCopiedLogs] = useState(false);
  const [exportedDiag, setExportedDiag] = useState(false);

  const [hiveTelemetry, setHiveTelemetry] = useState<TelemetrySummary>(() =>
    summarizeTurnTelemetry([])
  );
  const [showMissions, setShowMissions] = useState(false);
  const [missions, setMissions] = useState<MissionItem[]>([]);
  const [newMissionGoal, setNewMissionGoal] = useState("");
  const [newMissionApproval, setNewMissionApproval] = useState(true);

  const [showMcp, setShowMcp] = useState(false);
  const [mcpServers, setMcpServers] = useState<McpServerEntry[]>([]);
  const [mcpTools, setMcpTools] = useState<McpToolEntry[]>([]);

  const [traces, setTraces] = useState<TraceRow[]>([]);
  const [expandedId, setExpandedId] = useState<number | null>(null);

  const coreState = useMemo(
    () =>
      resolveDockCoreState({
        offline,
        degraded,
        rawVoiceMode,
        activeTool,
        askBusy,
      }),
    [offline, degraded, rawVoiceMode, activeTool, askBusy]
  );

  const waveSnapshot = useMemo(
    () => computeWaveformBars({ mode: coreState.mode, rms: voiceRms, wave: voiceWave }, 22),
    [coreState.mode, voiceRms, voiceWave]
  );

  const pushTrace = useCallback(
    (badge: string, tagCls: TraceRow["tagCls"], text: string, raw?: unknown) => {
      const id = nextTraceIdRef.current++;
      const ts = nowClock();
      setTraces((prev) => [...prev.slice(-140), { id, ts, badge, tagCls, text, raw }]);
    },
    []
  );

  const reportError = useCallback(
    (prefix: string, err: unknown, retryable = false, alsoLogTrace = false) => {
      const parsed = sanitizeDockError(err);
      const summary = prefix ? `${prefix} — ${parsed.summary}` : parsed.summary;
      setInlineErr({
        summary,
        detail: parsed.detail,
        retryable,
      });
      if (alsoLogTrace) {
        pushTrace("Error", "err", summary, parsed.detail);
      }
    },
    [pushTrace]
  );

  const syncOpenWindows = useCallback(async () => {
    try {
      const snap = await invoke<{ ok?: boolean; windows?: Array<{ role?: string }> }>(
        "hud_registry_snapshot"
      );
      if (snap?.ok && Array.isArray(snap.windows)) {
        const next = new Set<string>();
        for (const w of snap.windows) {
          const norm = normalizeRegistryRole(String(w.role || ""));
          if (norm) next.add(norm);
        }
        setOpenRoles(next);
      }
    } catch {
      // Registry snapshot is best-effort for open-pane indicator dots.
    }
  }, []);

  useEffect(() => {
    traceEndRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [traces.length]);

  // Observe waveform canvas resize so DPR stays sharp without any idle rAF loop.
  useEffect(() => {
    const canvas = waveCanvasRef.current;
    if (!canvas || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => setWaveResizeTick((n) => n + 1));
    ro.observe(canvas);
    return () => ro.disconnect();
  }, []);

  // Deterministic, event-driven DPR waveform draw (flat 1px hairline when idle/offline/silent).
  useEffect(() => {
    const canvas = waveCanvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const dpr = Math.max(1, Math.min(window.devicePixelRatio || 1, 2));
    const rect = canvas.getBoundingClientRect();
    const cssW = Math.max(1, Math.round(rect.width || canvas.clientWidth || 96));
    const cssH = Math.max(1, Math.round(rect.height || canvas.clientHeight || 20));
    const targetW = Math.round(cssW * dpr);
    const targetH = Math.round(cssH * dpr);
    if (canvas.width !== targetW || canvas.height !== targetH) {
      canvas.width = targetW;
      canvas.height = targetH;
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, cssW, cssH);

    const midY = Math.floor(cssH / 2) + 0.5;
    if (!waveSnapshot.active) {
      ctx.strokeStyle =
        coreState.mode === "offline"
          ? "rgba(239, 68, 68, 0.35)"
          : "rgba(148, 163, 184, 0.36)";
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(2, midY);
      ctx.lineTo(cssW - 2, midY);
      ctx.stroke();
      return;
    }

    const bars = waveSnapshot.bars;
    const slotW = (cssW - 4) / bars.length;
    const barW = Math.max(2, Math.floor(slotW * 0.52));
    ctx.fillStyle = coreState.mode === "speaking" ? "#fbbf24" : "#38bdf8";

    for (let i = 0; i < bars.length; i++) {
      const amp = bars[i];
      const half = Math.max(1.5, amp * (cssH / 2 - 2));
      const x = 2 + i * slotW + (slotW - barW) / 2;
      ctx.beginPath();
      ctx.roundRect(x, cssH / 2 - half, barW, half * 2, barW / 2);
      ctx.fill();
    }
  }, [waveSnapshot, coreState.mode, waveResizeTick]);

  const pollTelemetry = useCallback(
    async (manual = false) => {
      if (manual) setRefreshing(true);
      try {
        const t = await invoke<Record<string, unknown>>("dock_telemetry");
        const parsed = parseTelemetryMetrics(t);
        setMetrics(parsed);
        setThrottled(parsed.gpuThrottled);
        const rawWarm = t.local_model_status as { state?: unknown; model?: unknown } | null | undefined;
        if (rawWarm && typeof rawWarm === "object" && typeof rawWarm.state === "string") {
          setLocalWarmup({
            state: rawWarm.state,
            model: typeof rawWarm.model === "string" && rawWarm.model.trim() ? rawWarm.model.trim() : null,
          });
        }
        setOffline(false);
        setOfflineDiag("");
        setLastSyncTs(nowClock());

        if (typeof t.voice === "string" && t.voice.trim() && !sseConnectedRef.current) {
          setRawVoiceMode(t.voice);
        }

        const partialErrs: string[] = [];
        const [sessionRes, tlogRes, missionsRes, mcpRes] = await Promise.all([
          invoke<{ on?: boolean; camera?: boolean; cloud?: boolean }>("buttersauce_control", {
            action: "session_status",
            args: {},
          }).catch((e) => {
            partialErrs.push(`session: ${String(e)}`);
            return null;
          }),
          invoke<{ turns?: unknown[] }>("hive_turn_log", { limit: 15 }).catch((e) => {
            partialErrs.push(`turn-log: ${String(e)}`);
            return null;
          }),
          invoke<{ missions?: MissionItem[] }>("hive_missions_list").catch((e) => {
            partialErrs.push(`missions: ${String(e)}`);
            return null;
          }),
          invoke<{ servers?: McpServerEntry[]; tools?: McpToolEntry[] }>("hive_mcp_status", {
            refresh: false,
          }).catch((e) => {
            partialErrs.push(`mcp: ${String(e)}`);
            return null;
          }),
        ]);

        if (sessionRes) {
          setSessionOn(Boolean(sessionRes.on));
          setCameraOn(Boolean(sessionRes.camera));
          setCloudOn(Boolean(sessionRes.cloud));
        }
        if (Array.isArray(tlogRes?.turns)) {
          setHiveTelemetry(summarizeTurnTelemetry(tlogRes.turns as never[]));
        }
        if (Array.isArray(missionsRes?.missions)) {
          setMissions(missionsRes.missions);
        }
        if (Array.isArray(mcpRes?.servers)) {
          setMcpServers(mcpRes.servers);
        }
        if (Array.isArray(mcpRes?.tools)) {
          setMcpTools(mcpRes.tools);
        }

        const isDegraded = !parsed.busOk || partialErrs.length > 0;
        setDegraded(isDegraded);
        if (partialErrs.length > 0 && manual) {
          const joined = partialErrs.join(" · ");
          setInlineErr({
            summary: "Partial telemetry failure (core link active)",
            detail: joined,
            retryable: true,
          });
        }
        void syncOpenWindows();
      } catch (e) {
        const parsed = sanitizeDockError(e);
        setOffline(true);
        setDegraded(false);
        setOfflineDiag(parsed.detail);
        setMetrics(EMPTY_METRICS);
        setSessionOn(false);
        setCameraOn(false);
        setCloudOn(false);
        setHiveTelemetry(summarizeTurnTelemetry([]));
      } finally {
        if (manual) setRefreshing(false);
      }
    },
    [syncOpenWindows]
  );

  async function refreshAudioDevices() {
    try {
      const r = await invoke<{
        sources?: AudioDevice[];
        sinks?: AudioDevice[];
        pinned_source?: string;
        pinned_sink?: string;
      }>("audio_devices");
      const srcs = Array.isArray(r?.sources) ? r.sources : [];
      const snks = Array.isArray(r?.sinks) ? r.sinks : [];
      setSources(srcs);
      setSinks(snks);
      if (r?.pinned_source) setSelectedSrc(String(r.pinned_source));
      else if (srcs[0] && !selectedSrc) setSelectedSrc(srcs[0].name);
      if (r?.pinned_sink) setSelectedSink(String(r.pinned_sink));
      else if (snks[0] && !selectedSink) setSelectedSink(snks[0].name);
      setAudioStatus("");
    } catch (e) {
      setAudioStatus(sanitizeDockError(e).summary);
    }
  }

  const triggerInterrupt = useCallback(async () => {
    pushTrace("Interrupt", "err", "Interrupt signal sent");
    try {
      await invoke("buttersauce_control", { action: "interrupt", args: { reason: "dock_stop" } });
      setRawVoiceMode("idle");
      setActiveTool(false);
      setAskBusy(false);
      setVoiceRms(0);
      setVoiceWave([]);
    } catch (e) {
      reportError("Interrupt failed", e);
    }
  }, [pushTrace, reportError]);

  useEffect(() => {
    void pollTelemetry(false);
    const timer = setInterval(() => void pollTelemetry(false), 4000);

    void invoke<{ mode?: string }>("hive_pane_action", {
      action: "voice_fx",
      args: { action: "get" },
    })
      .then((r) => {
        if (r?.mode === "natural" || r?.mode === "daftpunk") setFxMode(r.mode);
      })
      .catch(() => {
        // Offline / initial probe handled cleanly by pollTelemetry offline state.
      });

    void invoke<{
      profile?: { onboarded?: boolean; operator_name?: string; language_lock?: string };
    }>("hive_pane_action", {
      action: "profile_get",
      args: {},
    })
      .then((r) => {
        const p = r?.profile;
        if (p) {
          setNeedsOnboarding(!p.onboarded);
          if (p.operator_name) setOperatorLabel(String(p.operator_name));
          setLanguageLock(p.language_lock ? String(p.language_lock) : "auto");
        }
      })
      .catch(() => {
        // Offline / initial probe handled cleanly by pollTelemetry offline state.
      });

    let lastEsc = 0;
    const onKey = (ev: KeyboardEvent) => {
      if ((ev.ctrlKey || ev.metaKey) && ev.key === ".") {
        ev.preventDefault();
        void triggerInterrupt();
        return;
      }
      if (ev.key !== "Escape") return;
      if (showQr || showAudioPicker || showMissions || showMcp || showSetup || inlineErr) {
        ev.preventDefault();
        setShowQr(false);
        setShowAudioPicker(false);
        setShowMissions(false);
        setShowMcp(false);
        setShowSetup(false);
        setInlineErr(null);
        return;
      }
      const tag = (ev.target as HTMLElement | null)?.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA") return;
      const now = Date.now();
      if (now - lastEsc < 1000 && sessionOn) {
        ev.preventDefault();
        lastEsc = 0;
        void invoke("buttersauce_control", {
          action: "session",
          args: { on: false },
        }).then(() => setSessionOn(false));
      } else {
        lastEsc = now;
      }
    };
    window.addEventListener("keydown", onKey);

    const unlistenStatus = listen<{ connected?: boolean }>("buttersauce-core-status", (ev) => {
      const conn = Boolean(ev.payload?.connected);
      sseConnectedRef.current = conn;
      setSseConnected(conn);
    });

    const unlistenVoice = listen<{
      mode?: string;
      floor?: string;
      rms?: number;
      duplex_rms?: number;
      wave?: number[];
    }>("buttersauce-voice", (ev) => {
      const p = ev.payload || {};
      const nextMode = String(p.mode || p.floor || "idle");
      setRawVoiceMode(nextMode);
      setVoiceRms(Number(p.rms ?? p.duplex_rms ?? 0));
      setVoiceWave(Array.isArray(p.wave) ? p.wave : []);
    });

    const unlistenChoreo = listen("hud-choreography", () => {
      void syncOpenWindows();
    });

    const unlistenCore = listen<Record<string, unknown>>("buttersauce-core", (ev) => {
      sseConnectedRef.current = true;
      setSseConnected(true);
      const raw = ev.payload || {};
      const data = (raw.data && typeof raw.data === "object" ? raw.data : raw) as Record<
        string,
        unknown
      >;
      const ety = String(data.type || raw.type || "");

      if (ety === "GpuThrottleChanged") {
        setThrottled(Boolean(data.throttled));
      } else if (ety === "FloorChanged" || ety === "floor_changed") {
        const owner = String(data.owner || data.state || "idle");
        setRawVoiceMode(owner);
        if (owner.toLowerCase() === "idle") {
          setActiveTool(false);
          setVoiceRms(0);
          setVoiceWave([]);
        } else {
          if (typeof data.rms === "number" && Number.isFinite(data.rms)) {
            setVoiceRms(data.rms);
          }
          if (Array.isArray(data.wave)) {
            setVoiceWave(data.wave as number[]);
          }
        }
      } else if (ety === "DeskTelemetry" || ety === "desk_telemetry") {
        const pool = data.provider_pool as Record<string, unknown> | undefined;
        if (pool) {
          if (typeof pool.gpu_throttled === "boolean") setThrottled(pool.gpu_throttled);
          if (typeof pool.local_model === "string" && pool.local_model.trim()) {
            const m = pool.local_model.trim();
            setMetrics((prev) => ({ ...prev, modelText: m, modelFull: m }));
          }
        }
      } else if (ety === "CognitiveTrace" || ety === "cognitive_trace") {
        const tr = (data.trace && typeof data.trace === "object" ? data.trace : {}) as Record<
          string,
          unknown
        >;
        const k = String(tr.kind || "");
        if (k === "heard") {
          pushTrace("Heard", "heard", `(${String(tr.source || "mic")}) "${String(tr.text || "")}"`);
        } else if (k === "thought") {
          const ph = String(tr.phase || "ReAct");
          const isHive =
            ph === "HiveRoute" ||
            ph === "HiveCouncil" ||
            ph === "HiveDelegate" ||
            ph === "Escalated";
          const badge = isHive ? "Hive" : `Thought ${String(tr.step ?? 0)}`;
          pushTrace(
            badge,
            "think",
            `${String(tr.reasoning || "")}${tr.model ? ` (${String(tr.model)})` : ""}`,
            tr
          );
        } else if (k === "tool_call") {
          setActiveTool(true);
          const toolName = String(tr.tool || "tool");
          pushTrace("Action", "tool", formatToolSummary(toolName, tr.args), {
            tool: toolName,
            args: tr.args,
          });
        } else if (k === "tool_result") {
          setActiveTool(false);
          if (!tr.ok) {
            pushTrace(
              `Error ${String(tr.duration_ms ?? 0)}ms`,
              "err",
              `${String(tr.tool || "tool")}: ${String(tr.summary || "")}`,
              tr.output_preview
            );
          } else {
            pushTrace(
              `OK ${String(tr.duration_ms ?? 0)}ms`,
              "tool",
              `${String(tr.tool || "tool")} completed`,
              tr.output_preview
            );
          }
        } else if (k === "speak") {
          setAskBusy(false);
          setActiveTool(false);
          const ms = Number(tr.total_turn_ms ?? 0);
          pushTrace(
            "Reply",
            "speak",
            `${String(tr.text || "")}${ms > 0 ? ` (${ms} ms)` : ""}`
          );
        } else if (k === "sentinel") {
          pushTrace("Sentinel", "err", `${String(tr.title || "")} — ${String(tr.detail || "")}`);
        } else if (k === "context_injected") {
          pushTrace(
            "CTX",
            "sys",
            `Window ${String(tr.active_window || "—")} · Branch ${String(tr.branch || "—")} · Free ${String(tr.vram_mib ?? 0)} MiB`,
            tr
          );
        }
      }
    });

    return () => {
      clearInterval(timer);
      window.removeEventListener("keydown", onKey);
      void unlistenStatus.then((f) => f());
      void unlistenVoice.then((f) => f());
      void unlistenChoreo.then((f) => f());
      void unlistenCore.then((f) => f());
    };
  }, [
    pollTelemetry,
    pushTrace,
    syncOpenWindows,
    triggerInterrupt,
    showQr,
    showAudioPicker,
    showMissions,
    showMcp,
    showSetup,
    inlineErr,
    sessionOn,
  ]);

  async function runAskCommand(query: string) {
    setAskBusy(true);
    setInlineErr(null);
    setLastAskQuery(query);
    pushTrace("Ask", "heard", query);
    try {
      const res = await invoke<{ ok?: boolean; reply?: string; text?: string; error?: string }>(
        "buttersauce_control",
        { action: "command", args: { text: query } }
      );
      if (res && res.ok === false && res.error) {
        reportError("Command failed", res.error, true);
      } else {
        const directReply = String(res?.reply || res?.text || "").trim();
        if (directReply) {
          pushTrace("Reply", "speak", directReply);
        }
      }
    } catch (e) {
      reportError("Command failed", e, true);
    } finally {
      setAskBusy(false);
    }
  }

  async function submitAsk(ev: React.FormEvent) {
    ev.preventDefault();
    const q = askText.trim();
    if (!q) {
      setAskInvalid(true);
      askInputRef.current?.focus();
      setTimeout(() => setAskInvalid(false), 1200);
      return;
    }
    setAskInvalid(false);
    setAskText("");
    await runAskCommand(q);
  }

  async function toggleSession() {
    const next = !sessionOn;
    setInlineErr(null);
    try {
      const r = await invoke<{ on?: boolean; cloud?: boolean }>("buttersauce_control", {
        action: "session",
        args: { on: next },
      });
      const isOn = Boolean(r?.on);
      setSessionOn(isOn);
      setCloudOn(Boolean(r?.cloud));
      if (!isOn) {
        setCameraOn(false);
        setRawVoiceMode("idle");
        setVoiceRms(0);
        setVoiceWave([]);
      }
      pushTrace(
        "System",
        "sys",
        isOn
          ? "Session enabled — audio & desktop presence armed."
          : "Session stopped — microphone and cloud vision disabled."
      );
    } catch (e) {
      reportError("Session toggle failed", e);
    }
  }

  async function toggleCloud() {
    setInlineErr(null);
    try {
      const r = await invoke<{ cloud?: boolean }>("buttersauce_control", {
        action: "session_cloud",
        args: { on: !cloudOn },
      });
      setCloudOn(Boolean(r?.cloud));
      pushTrace(
        "System",
        "sys",
        r?.cloud
          ? "Cloud vision enabled for this session."
          : "Cloud vision disabled — all screen frames remain local."
      );
    } catch (e) {
      reportError("Cloud toggle failed", e);
    }
  }

  async function allowFocusedWindow() {
    setInlineErr(null);
    try {
      const st = await invoke<{ window_id?: string }>("buttersauce_control", {
        action: "session_status",
        args: {},
      });
      const window_id = String(st?.window_id || "");
      const minted = await invoke<{ presence_token?: string }>("buttersauce_control", {
        action: "presence_mint",
        args: { kind: "allow", act: "allow", window_id, text: "" },
      });
      await invoke("buttersauce_control", {
        action: "act_allow",
        args: { id: window_id, presence_token: minted?.presence_token },
      });
      pushTrace("System", "sys", `Allowed focused window (${window_id || "active"}) for 10 s.`);
    } catch (e) {
      reportError("Allow action failed", e);
    }
  }

  async function confirmPendingAct() {
    setInlineErr(null);
    try {
      await invoke("buttersauce_control", { action: "dock_confirm", args: {} });
      pushTrace("System", "sys", "Confirmed pending desktop action.");
    } catch (e) {
      reportError("Confirm failed", e);
    }
  }

  async function openPane(item: PaneLauncherItem) {
    setInlineErr(null);
    try {
      if (item.command === "open_activity") {
        await invoke("open_activity");
      } else {
        await invoke("hud_open_role", { role: item.role });
      }
      setOpenRoles((prev) => new Set(prev).add(item.role));
      void syncOpenWindows();
    } catch (e) {
      reportError(`Open ${item.title} failed`, e);
    }
  }

  async function closeExtraPanes() {
    setInlineErr(null);
    try {
      await invoke("hud_close_extras");
      setOpenRoles(new Set());
      void syncOpenWindows();
    } catch (e) {
      reportError("Close panes failed", e);
    }
  }

  async function toggleQrPopover() {
    if (showQr) {
      setShowQr(false);
      return;
    }
    try {
      const url = metrics.pairingUrl;
      setQrTargetUrl(url);
      setQrIsTailscale(metrics.pairingIsTailscale);
      const dataUrl = await QRCode.toDataURL(url, {
        width: 152,
        margin: 1,
        color: { dark: "#e2e8f0", light: "#0b1120" },
      });
      setQrDataUrl(dataUrl);
      setShowQr(true);
    } catch (e) {
      reportError("QR generation failed", e);
    }
  }

  async function togglePin() {
    const next = !pinned;
    setPinned(next);
    setInlineErr(null);
    try {
      await invoke("hud_set_pinned", { windowId: "main", pinned: next });
    } catch (e) {
      setPinned(!next);
      reportError("Pin toggle failed", e);
    }
  }

  async function toggleMaximize() {
    setInlineErr(null);
    try {
      const isMax = await invoke<boolean>("dock_toggle_maximize");
      setMaximized(Boolean(isMax));
    } catch (e) {
      reportError("Maximize toggle failed", e);
    }
  }

  async function writeClipboardNative(text: string): Promise<boolean> {
    try {
      await invoke("hud_clipboard_text", { text });
      return true;
    } catch (e) {
      reportError("Clipboard copy failed", e);
      return false;
    }
  }

  async function copyLogs() {
    const text = formatLogsForClipboard(traces, inspectorMode) || "No activity logged yet.";
    if (await writeClipboardNative(text)) {
      setCopiedLogs(true);
      setTimeout(() => setCopiedLogs(false), 1800);
    }
  }

  async function exportDiagnostics() {
    const payload = buildDiagnosticExport({
      traces,
      telemetry: hiveTelemetry,
      missions,
      mcpServers,
      mcpTools,
    });
    if (await writeClipboardNative(payload)) {
      setExportedDiag(true);
      setTimeout(() => setExportedDiag(false), 1800);
    }
  }

  async function toggleVoiceFx() {
    setInlineErr(null);
    try {
      const r = await invoke<{ mode?: string }>("hive_pane_action", {
        action: "voice_fx",
        args: { action: "toggle" },
      });
      if (r?.mode === "natural" || r?.mode === "daftpunk") {
        setFxMode(r.mode);
      }
    } catch (e) {
      reportError("Voice FX toggle failed", e);
    }
  }

  async function cycleLanguageLock() {
    const prev = languageLock;
    const next = nextLanguageLockCycle(languageLock);
    setLanguageLock(next);
    setInlineErr(null);
    try {
      const r = await invoke<{ language_lock?: string }>("hive_pane_action", {
        action: "profile_set_language_lock",
        args: { language: next },
      });
      setLanguageLock(r?.language_lock ? String(r.language_lock) : "auto");
      pushTrace("System", "sys", `ASR language lock set to ${formatLanguageLockLabel(next)}.`);
    } catch (e) {
      setLanguageLock(prev);
      reportError("Language lock failed", e);
    }
  }

  async function createMission(ev: React.FormEvent) {
    ev.preventDefault();
    const goal = newMissionGoal.trim();
    if (!goal) return;
    setNewMissionGoal("");
    setInlineErr(null);
    try {
      await invoke("hive_mission_create", {
        goal,
        approvalRequired: newMissionApproval,
      });
      pushTrace("Action", "tool", `Queued mission: ${goal}`);
      const r = await invoke<{ missions?: MissionItem[] }>("hive_missions_list");
      if (Array.isArray(r?.missions)) setMissions(r.missions);
    } catch (e) {
      reportError("Mission create failed", e);
    }
  }

  async function actOnMission(missionId: string, action: "approve" | "cancel") {
    setInlineErr(null);
    try {
      await invoke("hive_mission_action", { missionId, action });
      const r = await invoke<{ missions?: MissionItem[] }>("hive_missions_list");
      if (Array.isArray(r?.missions)) setMissions(r.missions);
    } catch (e) {
      reportError(`Mission ${action} failed`, e);
    }
  }

  async function refreshMcpRegistry() {
    setInlineErr(null);
    try {
      const r = await invoke<{ servers?: McpServerEntry[]; tools?: McpToolEntry[] }>(
        "hive_mcp_status",
        { refresh: true }
      );
      if (Array.isArray(r?.servers)) setMcpServers(r.servers);
      if (Array.isArray(r?.tools)) setMcpTools(r.tools);
    } catch (e) {
      reportError("MCP refresh failed", e);
    }
  }

  const missionCounts = summarizeMissions(missions);
  const visibleTraces = filterVisibleTraces(traces, inspectorMode);

  const connLabel = offline
    ? "Hive Offline"
    : degraded
      ? "Hive Degraded"
      : sseConnected
        ? "Hive Live"
        : "Hive Ready";
  const connCls = offline ? "err" : degraded ? "warn" : "ok";

  const modePillCls = `mode-${coreState.mode}`;

  const displayModel = offline
    ? "—"
    : metrics.modelText !== "—"
      ? metrics.modelText
      : hiveTelemetry.turnCount > 0
        ? hiveTelemetry.latestModel
        : "—";

  const verifyLabel = offline
    ? "—"
    : hiveTelemetry.turnCount > 0
      ? formatDockEnum(hiveTelemetry.verifierLabel)
      : "Idle";

  return (
    <div className="dock-glass" data-testid="command-dock">
      {/* Band 1: Header, Core State, Telemetry Pills, and Pinned Window Chrome */}
      <header className="dock-header" data-testid="dock-header" data-tauri-drag-region>
        <div className="dock-brand-group" data-tauri-drag-region>
          <ArcReactor
            mode={coreState.mode}
            rms={voiceRms}
            wave={voiceWave}
            throttled={throttled}
            size={26}
          />
          <span className="dock-logo" data-tauri-drag-region>
            BUTTERSAUCE
          </span>
          <span
            className={`dock-pill ${modePillCls}`}
            data-testid="dock-mode-pill"
            title={`Core State: ${coreState.label}`}
          >
            <span className={`hud-led mode-${coreState.mode}`} />
            <span>{coreState.label}</span>
          </span>
          <span
            className={`dock-pill ${connCls}`}
            data-testid="dock-conn-pill"
            title={sseConnected ? "Hive HTTP & SSE stream connected" : "Hive HTTP polling active"}
          >
            {connLabel}
          </span>
          {metrics.localOnly ? (
            <span
              className="dock-pill ok"
              data-testid="dock-local-pill"
              title="BUTTERSAUCE_LOCAL_ONLY=1 active — external cloud calls blocked"
            >
              Local Only
            </span>
          ) : null}
          {throttled ? (
            <span
              className="dock-pill warn"
              data-testid="dock-throttle-pill"
              title="GPU thermal or VRAM throttle active"
            >
              GPU Throttled
            </span>
          ) : null}
        </div>

        <div className="dock-metrics nodrag" data-testid="dock-metrics">
          <span className="dock-pill" data-testid="dock-cpu-pill" title="Host CPU utilization">
            <span className="dock-pill-label">CPU</span>
            <span>{offline ? "—" : metrics.cpuText}</span>
          </span>
          <span className="dock-pill" data-testid="dock-ram-pill" title="Host RAM used / total">
            <span className="dock-pill-label">RAM</span>
            <span>{offline ? "—" : metrics.ramText}</span>
          </span>
          <span className="dock-pill" data-testid="dock-gpu-pill" title="GPU utilization & free VRAM">
            <span className="dock-pill-label">GPU</span>
            <span>{offline ? "—" : metrics.gpuText}</span>
          </span>
          <span
            className="dock-pill dock-pill-model"
            data-testid="dock-model-pill"
            title={displayModel !== "—" ? `Active model: ${displayModel}` : "No active model reported"}
          >
            <span className="dock-pill-label">Model</span>
            <span className="dock-pill-model-val">{displayModel}</span>
          </span>
          <button
            type="button"
            className={`dock-pill clickable ${metrics.worktrees > 0 ? "warn" : ""}`}
            data-testid="dock-wt-btn"
            onClick={() =>
              void openPane({
                role: "code_diff",
                label: "DIFF",
                title: "Code Diff",
                command: "hud_open_role",
              })
            }
            title="Open Code Diff & active worktrees"
          >
            <span className="dock-pill-label">
              <span className="dock-wt-short">WT</span>
              <span className="dock-wt-long">Worktrees</span>
            </span>
            <span>{offline ? "—" : metrics.worktrees}</span>
          </button>
          <button
            type="button"
            className={`dock-pill clickable ${!offline && metrics.iphoneState === "up" ? "ok" : ""}`}
            data-testid="dock-iphone-btn"
            onClick={() => void toggleQrPopover()}
            title="Pair iPhone PWA via QR code"
          >
            <QrCode size={11} />
            <span>{offline ? "iPhone —" : `iPhone ${metrics.iphoneText}`}</span>
          </button>
        </div>

        <div className="hud-chrome-btns nodrag" data-testid="dock-chrome">
          <button
            type="button"
            data-testid="dock-minimize"
            className="hud-icon-btn"
            onClick={() => void invoke("dock_minimize")}
            title="Minimize dock"
            aria-label="Minimize dock"
          >
            <Minus size={12} />
          </button>
          <button
            type="button"
            data-testid="dock-pin"
            className={`hud-icon-btn${pinned ? " active" : ""}`}
            onClick={() => void togglePin()}
            title={pinned ? "Pinned on top (click to unpin)" : "Unpinned (click to pin on top)"}
            aria-label={pinned ? "Unpin dock" : "Pin dock"}
          >
            {pinned ? <Pin size={12} /> : <PinOff size={12} />}
          </button>
          <button
            type="button"
            data-testid="dock-maximize"
            className={`hud-icon-btn${maximized ? " active" : ""}`}
            onClick={() => void toggleMaximize()}
            title={maximized ? "Restore dock size" : "Expand dock"}
            aria-label={maximized ? "Restore dock size" : "Expand dock"}
          >
            {maximized ? <Minimize2 size={12} /> : <Maximize2 size={12} />}
          </button>
          <button
            type="button"
            data-testid="dock-hide"
            className="hud-icon-btn close"
            onClick={() => void invoke("dock_hide")}
            title="Hide dock"
            aria-label="Hide dock"
          >
            <X size={12} />
          </button>
        </div>
      </header>

      {/* Band 2: Framed Ask Input, Real DPR Waveform Capsule, and Session Controls */}
      <div className="dock-command-row nodrag" data-testid="dock-command-row">
        <form className="dock-ask-form" onSubmit={(e) => void submitAsk(e)}>
          <div className="dock-input-wrap">
            <input
              ref={askInputRef}
              data-testid="dock-ask-input"
              className={`dock-ask-input${askInvalid ? " invalid" : ""}`}
              value={askText}
              onChange={(e) => {
                setAskText(e.target.value);
                if (askInvalid) setAskInvalid(false);
              }}
              placeholder={
                offline
                  ? "Hive offline — commands paused…"
                  : askInvalid
                    ? "Enter a question or command first…"
                    : "Ask BUTTERSAUCE or issue a command…"
              }
              aria-label="Ask BUTTERSAUCE"
              disabled={askBusy || offline}
            />
            {askText && !offline ? (
              <button
                type="button"
                data-testid="dock-ask-clear"
                className="dock-input-clear"
                onClick={() => {
                  setAskText("");
                  askInputRef.current?.focus();
                }}
                title="Clear input"
                aria-label="Clear input"
              >
                <X size={12} />
              </button>
            ) : null}
          </div>
          <button
            type="submit"
            data-testid="dock-ask-submit"
            className="dock-btn primary"
            disabled={askBusy || offline}
          >
            <Send size={12} />
            <span>{askBusy ? "Sending…" : "Ask"}</span>
          </button>
          <button
            type="button"
            data-testid="dock-interrupt"
            className="dock-btn danger"
            disabled={offline}
            onClick={() => void triggerInterrupt()}
            title="Interrupt active speech or turn (Ctrl+.)"
          >
            <Square size={10} fill="currentColor" />
            <span>Stop</span>
          </button>
        </form>

        <div
          className={`dock-wave-capsule${offline ? " disabled" : ""}`}
          data-testid="dock-wave-capsule"
          title={
            waveSnapshot.active
              ? `Live audio level (${coreState.label})`
              : "Audio waveform idle (flat hairline when silent)"
          }
        >
          <button
            type="button"
            data-testid="dock-audio-btn"
            className={`dock-wave-trigger${showAudioPicker ? " active" : ""}`}
            disabled={offline}
            onClick={() => {
              const next = !showAudioPicker;
              setShowAudioPicker(next);
              setShowMissions(false);
              setShowMcp(false);
              if (next) void refreshAudioDevices();
            }}
            title="Configure PipeWire microphone & speaker routing"
          >
            <AudioLines size={11} />
            <span>Audio</span>
          </button>
          <canvas
            ref={waveCanvasRef}
            width={96}
            height={20}
            className="dock-wave-canvas"
            data-testid="dock-wave-canvas"
            data-wave-active={waveSnapshot.active ? "true" : "false"}
          />
        </div>

        <div className="dock-safety-group" data-testid="dock-safety-group">
          <button
            type="button"
            data-testid="dock-session-btn"
            className={`dock-btn ${!offline && sessionOn ? "ok" : ""}`}
            disabled={offline}
            onClick={() => void toggleSession()}
            title={
              sessionOn
                ? "Session active — click to stop mic and desktop capture"
                : "Session off — click to arm mic and desktop presence"
            }
          >
            <span>{!offline && sessionOn ? "Session: Live" : "Session: Off"}</span>
          </button>
          <button
            type="button"
            data-testid="dock-cloud-btn"
            className={`dock-btn ${!offline && cloudOn ? "warn" : ""}`}
            disabled={offline}
            onClick={() => void toggleCloud()}
            title="Toggle cloud vision for this session. Off keeps every screen frame local."
          >
            <span>{!offline && cloudOn ? "Cloud: On" : "Cloud: Off"}</span>
          </button>
          <button
            type="button"
            data-testid="dock-allow-btn"
            className="dock-btn"
            disabled={offline}
            onClick={() => void allowFocusedWindow()}
            title="Allow desktop acts on the focused window (10 s single-use token)"
          >
            Allow
          </button>
          <button
            type="button"
            data-testid="dock-confirm-btn"
            className="dock-btn primary"
            disabled={offline}
            onClick={() => void confirmPendingAct()}
            title="Confirm pending desktop action"
          >
            Confirm
          </button>
          <span
            className={`dock-cam-badge ${offline ? "muted" : cameraOn ? "ok" : ""}`}
            data-testid="dock-cam-pill"
            title="Physical camera capture status"
          >
            {offline ? "Cam: —" : cameraOn ? "Cam: On" : "Cam: Off"}
          </span>
        </div>
      </div>

      {/* Band 3: Framed Pane Launcher Strip & Utilities */}
      <div className="dock-launcher-row nodrag" data-testid="dock-launcher-row">
        <div className="dock-nav-group" data-testid="dock-pane-launcher">
          {PANE_BUTTONS.map((p) => {
            const isOpen = openRoles.has(p.role);
            return (
              <button
                key={p.role}
                type="button"
                data-testid={`dock-launch-${p.role}`}
                className={`dock-nav-btn${isOpen ? " open" : ""}`}
                title={`${p.title}${isOpen ? " (open)" : ""}`}
                onClick={() => void openPane(p)}
              >
                {isOpen ? <span className="dock-nav-dot" /> : null}
                <span>{p.label}</span>
              </button>
            );
          })}
          <span className="dock-nav-sep" aria-hidden="true" />
          <button
            type="button"
            data-testid="dock-clear-panes"
            className="dock-nav-btn"
            onClick={() => void closeExtraPanes()}
            title="Close all open side panes"
          >
            Clear
          </button>
        </div>

        <div className="dock-util-group" data-testid="dock-util-group">
          <button
            type="button"
            data-testid="dock-fx-btn"
            className={`dock-util-btn ${offline ? "" : fxMode === "daftpunk" ? "active" : "ok"}`}
            disabled={offline}
            onClick={() => void toggleVoiceFx()}
            title="Toggle voice output filter (Natural vs Vocoder)"
          >
            {offline ? "Voice: —" : formatVoiceFxLabel(fxMode)}
          </button>
          <button
            type="button"
            data-testid="dock-lang-btn"
            className={`dock-util-btn ${!offline && languageLock !== "auto" ? "ok" : ""}`}
            disabled={offline}
            onClick={() => void cycleLanguageLock()}
            title="Cycle Whisper ASR language lock (Auto -> EN -> PT -> IT)"
          >
            {offline ? "Lang: —" : `Lang: ${formatLanguageLockLabel(languageLock)}`}
          </button>
          <button
            type="button"
            data-testid="dock-missions-btn"
            className={`dock-util-btn ${offline
                ? ""
                : missionCounts.waitingApproval > 0
                  ? "warn"
                  : showMissions || missionCounts.running > 0
                    ? "active"
                    : ""
              }`}
            disabled={offline}
            onClick={() => {
              setShowMissions((v) => !v);
              setShowMcp(false);
              setShowAudioPicker(false);
            }}
            title="Toggle Autonomous Missions drawer"
          >
            {offline ? "Missions" : missionCounts.total > 0 ? `Missions (${missionCounts.total})` : "Missions"}
          </button>
          <button
            type="button"
            data-testid="dock-mcp-btn"
            className={`dock-util-btn ${!offline && showMcp ? "active" : ""}`}
            disabled={offline}
            onClick={() => {
              const next = !showMcp;
              setShowMcp(next);
              setShowMissions(false);
              setShowAudioPicker(false);
              if (next) void refreshMcpRegistry();
            }}
            title="Toggle MCP servers & tools drawer"
          >
            {offline ? "MCP" : `MCP (${mcpTools.length})`}
          </button>
          <button
            type="button"
            data-testid="dock-copy-btn"
            className={`dock-util-btn ${copiedLogs ? "ok" : ""}`}
            onClick={() => void copyLogs()}
            title="Copy visible activity log to clipboard"
          >
            {copiedLogs ? <Check size={11} /> : <Copy size={11} />}
            <span>{copiedLogs ? "Copied" : "Copy"}</span>
          </button>
          <button
            type="button"
            data-testid="dock-export-btn"
            className={`dock-util-btn ${exportedDiag ? "ok" : ""}`}
            onClick={() => void exportDiagnostics()}
            title="Copy structured JSON diagnostics bundle to clipboard"
          >
            <span>{exportedDiag ? "Exported" : "Export"}</span>
          </button>
          <button
            type="button"
            data-testid="dock-inspect-btn"
            className={`dock-util-btn ${inspectorMode ? "warn" : ""}`}
            onClick={() => setInspectorMode((v) => !v)}
            title="Toggle raw trace & JSON inspector"
          >
            <Terminal size={11} />
            <span>Inspect</span>
          </button>
          <button
            type="button"
            data-testid="dock-setup-btn"
            className={`dock-util-btn ${needsOnboarding ? "warn" : ""}`}
            onClick={() => setShowSetup(true)}
            title={
              operatorLabel
                ? `Operator setup & voice profile (${operatorLabel})`
                : "Operator setup & voice profile"
            }
          >
            <Settings size={11} />
            <span>{needsOnboarding ? "Setup!" : "Setup"}</span>
          </button>
        </div>
      </div>

      {/* Optional Contextual Drawers (Framed) */}
      {showAudioPicker ? (
        <div className="dock-drawer nodrag" data-testid="dock-audio-drawer">
          <div className="dock-drawer-row">
            <span className="dock-kpi-chip">Mic</span>
            <select
              className="dock-select"
              data-testid="dock-audio-src"
              value={selectedSrc}
              onChange={(e) => setSelectedSrc(e.target.value)}
            >
              {sources.length === 0 ? <option value="">No sources reported</option> : null}
              {sources.map((s) => (
                <option key={s.name} value={s.name}>
                  {s.description || s.name}
                </option>
              ))}
            </select>
            <span className="dock-kpi-chip">Speaker</span>
            <select
              className="dock-select"
              data-testid="dock-audio-sink"
              value={selectedSink}
              onChange={(e) => setSelectedSink(e.target.value)}
            >
              {sinks.length === 0 ? <option value="">No outputs reported</option> : null}
              {sinks.map((s) => (
                <option key={s.name} value={s.name}>
                  {s.description || s.name}
                </option>
              ))}
            </select>
            <button
              type="button"
              className="dock-btn compact primary"
              onClick={async () => {
                try {
                  await invoke("audio_pin", {
                    source: selectedSrc || null,
                    sink: selectedSink || null,
                  });
                  setAudioStatus("Pinned");
                } catch (e) {
                  setAudioStatus(sanitizeDockError(e).summary);
                }
              }}
            >
              Pin
            </button>
            <button
              type="button"
              className="dock-btn compact"
              onClick={async () => {
                try {
                  await invoke("audio_pin", { source: null, sink: null });
                  setAudioStatus("Auto routing");
                } catch (e) {
                  setAudioStatus(sanitizeDockError(e).summary);
                }
              }}
            >
              Auto
            </button>
            {audioStatus ? <span className="dock-kpi-chip ok">{audioStatus}</span> : null}
            <button
              type="button"
              className="dock-btn compact"
              onClick={() => setShowAudioPicker(false)}
            >
              Close
            </button>
          </div>
        </div>
      ) : null}

      {showMissions ? (
        <div className="dock-drawer nodrag" data-testid="dock-missions-drawer">
          <form onSubmit={(e) => void createMission(e)} className="dock-drawer-row">
            <input
              className="dock-ask-input"
              style={{ flex: 1, height: 24, paddingRight: 8 }}
              value={newMissionGoal}
              onChange={(e) => setNewMissionGoal(e.target.value)}
              placeholder="New multi-step engineering mission goal…"
            />
            <label style={{ fontSize: 11, color: "#cbd5e1", display: "flex", alignItems: "center", gap: 4 }}>
              <input
                type="checkbox"
                checked={newMissionApproval}
                onChange={(e) => setNewMissionApproval(e.target.checked)}
              />
              Approval Gate
            </label>
            <button type="submit" className="dock-btn compact primary">
              Start Mission
            </button>
            <button
              type="button"
              className="dock-btn compact"
              onClick={() => setShowMissions(false)}
            >
              Close
            </button>
          </form>
          {missions.length === 0 ? (
            <div className="dock-kpi-chip muted" style={{ alignSelf: "flex-start" }}>
              No missions recorded yet
            </div>
          ) : (
            missions.map((m) => (
              <div
                key={m.id}
                className="trace-line"
                style={{ alignItems: "center" }}
              >
                <span
                  className={`dock-kpi-chip ${m.status === "ready_to_merge"
                      ? "ok"
                      : m.status === "waiting_approval" || m.status === "failed"
                        ? "warn"
                        : ""
                    }`}
                >
                  {formatDockEnum(m.status)}
                </span>
                <span className="trace-text">{m.goal}</span>
                <span className="dock-kpi-chip muted">
                  {`Step ${m.current_step}/${m.max_steps} · $${Number(m.total_cost_usd || 0).toFixed(4)}`}
                </span>
                {m.status === "waiting_approval" ? (
                  <button
                    type="button"
                    className="dock-btn compact primary"
                    onClick={() => void actOnMission(m.id, "approve")}
                  >
                    Approve
                  </button>
                ) : null}
                {m.status !== "completed" && m.status !== "cancelled" ? (
                  <button
                    type="button"
                    className="dock-btn compact danger"
                    onClick={() => void actOnMission(m.id, "cancel")}
                  >
                    Cancel
                  </button>
                ) : null}
              </div>
            ))
          )}
        </div>
      ) : null}

      {showMcp ? (
        <div className="dock-drawer nodrag" data-testid="dock-mcp-drawer">
          <div className="dock-drawer-row" style={{ justifyContent: "space-between" }}>
            <span className="dock-kpi-chip">
              {`MCP Servers (${mcpServers.length}) · Tools (${mcpTools.length})`}
            </span>
            <div style={{ display: "flex", gap: 5 }}>
              <button
                type="button"
                className="dock-btn compact"
                onClick={() => void refreshMcpRegistry()}
              >
                Refresh
              </button>
              <button
                type="button"
                className="dock-btn compact"
                onClick={() => setShowMcp(false)}
              >
                Close
              </button>
            </div>
          </div>
          {mcpServers.length === 0 ? (
            <div className="dock-kpi-chip muted" style={{ alignSelf: "flex-start" }}>
              No MCP servers configured (~/.config/buttersauce/mcp.json)
            </div>
          ) : (
            mcpServers.map((s) => (
              <div key={s.name} className="trace-line" style={{ alignItems: "center" }}>
                <span className={`dock-kpi-chip ${s.connected ? "ok" : "warn"}`}>
                  {s.connected ? "Connected" : "Offline"}
                </span>
                <span className="trace-text">
                  {`${s.name} · ${formatDockEnum(s.transport)} · ${s.tool_count} tools${s.error ? ` (${s.error})` : ""}`}
                </span>
              </div>
            ))
          )}
          {mcpTools.map((t) => (
            <div key={t.qualified_name} className="trace-line" style={{ alignItems: "center" }}>
              <span
                className={`dock-kpi-chip ${t.tier === "approval_required" ? "warn" : "ok"}`}
              >
                {formatDockEnum(t.tier)}
              </span>
              <span className="trace-text">{t.qualified_name}</span>
            </div>
          ))}
        </div>
      ) : null}

      {showQr && qrDataUrl ? (
        <div className="dock-qr-popover nodrag" data-testid="dock-qr-popover">
          <span className="dock-kpi-chip">
            {qrIsTailscale ? "iPhone Tailscale Pairing" : "Local Mobile Endpoint"}
          </span>
          <img src={qrDataUrl} alt="Pair iPhone QR" width={140} height={140} />
          <span className="dock-kpi-chip muted">{qrTargetUrl}</span>
          {!qrIsTailscale ? (
            <span className="dock-kpi-chip warn">Tailscale IPv4 unavailable — localhost only</span>
          ) : null}
          <button
            type="button"
            className="dock-btn compact"
            onClick={() => setShowQr(false)}
          >
            Close
          </button>
        </div>
      ) : null}

      {/* Band 4: Framed Live Feed, Structured Telemetry Header, and Honest Offline/Error States */}
      <section className="dock-feed-panel nodrag" data-testid="dock-feed-panel">
        <div className="dock-feed-header" data-testid="dock-feed-header">
          <div className="dock-feed-kpis">
            <span
              className={`dock-kpi-chip ${offline ? "muted" : hiveTelemetry.verifierOk ? "ok" : "warn"
                }`}
              data-testid="dock-verify-chip"
            >
              {`Verify: ${verifyLabel}`}
            </span>
            <span className="dock-kpi-chip" data-testid="dock-cost-chip">
              {offline || hiveTelemetry.turnCount === 0
                ? "Cost: —"
                : `Cost: $${hiveTelemetry.totalCostUsd.toFixed(4)}`}
            </span>
            <span className="dock-kpi-chip" data-testid="dock-esc-chip">
              {offline || hiveTelemetry.turnCount === 0
                ? "Escalations: —"
                : `Escalations: ${hiveTelemetry.escalatedCount}/${hiveTelemetry.turnCount}`}
            </span>
            <span className="dock-kpi-chip" data-testid="dock-mission-chip">
              {offline
                ? "Missions: —"
                : `Missions: ${missionCounts.running} active · ${missionCounts.waitingApproval} approval · ${missionCounts.readyToMerge} ready`}
            </span>
            {!offline && (localWarmup.state === "warming" || localWarmup.state === "ready") ? (
              <span
                className={`dock-kpi-chip ${localWarmup.state === "warming" ? "warn" : "ok"}`}
                data-testid="dock-warmup-chip"
              >
                {localWarmup.state === "warming"
                  ? `Warming ${localWarmup.model ?? "local model"}…`
                  : `Local Ready${localWarmup.model ? ` · ${localWarmup.model}` : ""}`}
              </span>
            ) : null}
          </div>
          <div className="dock-feed-right">
            <span className="dock-kpi-chip muted" data-testid="dock-sync-ts" title="Last successful telemetry sync">
              {`Sync ${lastSyncTs}`}
            </span>
            {!offline ? (
              <button
                type="button"
                data-testid="dock-refresh"
                className="dock-btn compact"
                onClick={() => void pollTelemetry(true)}
                disabled={refreshing}
                title="Refresh telemetry and open window state"
              >
                <RefreshCw size={11} />
                <span>{refreshing ? "Syncing…" : "Refresh"}</span>
              </button>
            ) : null}
          </div>
        </div>

        {!offline && inlineErr ? (
          <div className="dock-inline-err" data-testid="dock-inline-error" role="alert">
            <div className="dock-inline-err-main">
              <AlertTriangle size={13} style={{ flexShrink: 0 }} />
              <span className="dock-inline-err-text" title={inlineErr.summary}>
                {inlineErr.summary}
              </span>
            </div>
            <div className="dock-inline-err-actions">
              <details className="dock-diag-details">
                <summary>Diagnostics</summary>
                <pre className="dock-diag-pre">{inlineErr.detail}</pre>
              </details>
              {inlineErr.retryable && lastAskQuery ? (
                <button
                  type="button"
                  data-testid="dock-error-retry"
                  className="dock-btn compact primary"
                  onClick={() => void runAskCommand(lastAskQuery)}
                >
                  Retry
                </button>
              ) : null}
              <button
                type="button"
                data-testid="dock-error-dismiss"
                className="dock-btn compact"
                onClick={() => setInlineErr(null)}
              >
                Dismiss
              </button>
            </div>
          </div>
        ) : null}

        {offline ? (
          <div className="dock-offline-card" data-testid="dock-offline-panel" role="status">
            <div className="dock-offline-info">
              <div className="dock-offline-title">
                <WifiOff size={14} style={{ color: "#f87171", flexShrink: 0 }} />
                <span>Hive Backend Offline</span>
              </div>
              <div className="dock-offline-sub">
                Telemetry, voice routing, and command dispatch are paused until the local Hive service responds.
              </div>
              <details className="dock-diag-details">
                <summary>Diagnostics</summary>
                <pre className="dock-diag-pre">{offlineDiag || "No response from Hive loopback endpoint."}</pre>
              </details>
            </div>
            <button
              type="button"
              data-testid="dock-offline-retry"
              className="dock-btn primary"
              onClick={() => void pollTelemetry(true)}
              disabled={refreshing}
            >
              <RefreshCw size={12} />
              <span>{refreshing ? "Retrying…" : "Retry"}</span>
            </button>
          </div>
        ) : (
          <div className="dock-trace hud-scroll" data-testid="dock-trace-list">
            {visibleTraces.length === 0 ? (
              <div className="trace-line" data-testid="dock-trace-empty">
                <span className="trace-ts">{lastSyncTs}</span>
                <span className="trace-tag sys">System</span>
                <span className="trace-text">
                  Connected to Hive — awaiting command, voice input, or pane event.
                </span>
              </div>
            ) : (
              visibleTraces.map((row) => (
                <div key={row.id}>
                  <div className="trace-line" data-testid="dock-trace-row">
                    <span className="trace-ts">{row.ts}</span>
                    <span className={`trace-tag ${row.tagCls}`}>{row.badge}</span>
                    <span className="trace-text">{row.text}</span>
                    {inspectorMode && row.raw !== undefined ? (
                      <button
                        type="button"
                        className="dock-btn compact"
                        onClick={() => setExpandedId(expandedId === row.id ? null : row.id)}
                      >
                        JSON
                      </button>
                    ) : null}
                  </div>
                  {inspectorMode && expandedId === row.id && row.raw !== undefined ? (
                    <pre className="dock-diag-pre" style={{ marginLeft: 74, marginBottom: 4 }}>
                      {JSON.stringify(row.raw, null, 2)}
                    </pre>
                  ) : null}
                </div>
              ))
            )}
            <div ref={traceEndRef} />
          </div>
        )}
      </section>

      <SetupWizardModal
        open={showSetup}
        onClose={() => setShowSetup(false)}
        onSaved={(p: OperatorProfileData) => {
          setNeedsOnboarding(!p.onboarded);
          setOperatorLabel(p.operator_name);
        }}
      />
    </div>
  );
}
