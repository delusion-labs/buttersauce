import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  Activity,
  AlertTriangle,
  ArrowRight,
  Camera,
  Check,
  Copy,
  FileCode2,
  GitCompare,
  Monitor,
  Network,
  Paperclip,
  RefreshCw,
  Send,
  ShieldCheck,
  Smartphone,
  Square,
  WifiOff,
  X,
} from "lucide-react";
import QRCode from "qrcode";
import { ArcReactor } from "../components/ArcReactor";
import { type WorkspaceViewId } from "../components/WorkspaceContext";
import {
  filterVisibleTraces,
  formatToolSummary,
  type TraceEntry,
} from "../hud-helpers";
import {
  stepLabel,
  threadRowsFromTraces,
  userBubble,
} from "../assistant-thread";
import {
  computeWaveformBars,
  parseTelemetryMetrics,
  resolveDockCoreState,
  sanitizeDockError,
  type DockTelemetryMetrics,
} from "../dock-helpers";
import {
  getAutonomyMeta,
  type AutonomyModeId,
} from "../autonomy-helpers";
import {
  SANDBOX_DIFF_PROMPT,
  SCREEN_LOOK_PROMPT,
  UNIQUE_LAUNCH_CARDS,
  formatDoctorLaunchSummary,
  resolvePhonePairingTarget,
} from "../first-run-actions";

interface AssistantViewProps {
  onNavigate: (view: WorkspaceViewId) => void;
  autonomyMode: AutonomyModeId;
  offline: boolean;
  offlineDiag: string;
  lastSyncTs: string;
  refreshing: boolean;
  localWarmup: { state: string; model: string | null };
  telemetryRaw: Record<string, unknown> | null;
  onRefresh: () => Promise<void>;
}

const EMPTY_METRICS: DockTelemetryMetrics = parseTelemetryMetrics(null);

function nowClock(): string {
  return new Date().toLocaleTimeString("en-GB", { hour12: false });
}

export function AssistantView({
  onNavigate,
  autonomyMode,
  offline,
  offlineDiag,
  lastSyncTs,
  refreshing,
  localWarmup,
  telemetryRaw,
  onRefresh,
}: AssistantViewProps) {
  const waveCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const nextTraceIdRef = useRef(1);
  const askInputRef = useRef<HTMLInputElement | null>(null);
  const streamEndRef = useRef<HTMLDivElement | null>(null);

  const [askText, setAskText] = useState("");
  const [askBusy, setAskBusy] = useState(false);
  const [lastAskQuery, setLastAskQuery] = useState<string | null>(null);

  const [sessionOn, setSessionOn] = useState(false);
  const [cameraOn, setCameraOn] = useState(false);

  const [inlineErr, setInlineErr] = useState<{
    summary: string;
    detail: string;
    retryable?: boolean;
  } | null>(null);

  const [rawVoiceMode, setRawVoiceMode] = useState("idle");
  const [activeTool, setActiveTool] = useState(false);
  const [voiceRms, setVoiceRms] = useState(0);
  const [voiceWave, setVoiceWave] = useState<number[]>([]);
  const [throttled, setThrottled] = useState(false);

  const [traces, setTraces] = useState<TraceEntry[]>(() => {
    try {
      const raw = localStorage.getItem("buttersauce.assistant.traces.v1");
      if (!raw) return [];
      const parsed = JSON.parse(raw) as TraceEntry[];
      return Array.isArray(parsed) ? parsed.slice(-100) : [];
    } catch {
      return [];
    }
  });
  const [copiedId, setCopiedId] = useState<number | null>(null);
  const [expandedToolId, setExpandedToolId] = useState<number | null>(null);
  const [stepStartedAt, setStepStartedAt] = useState<number | null>(null);
  const [elapsedSec, setElapsedSec] = useState(0);
  const [attachedFolders, setAttachedFolders] = useState<string[]>([]);
  const [attachErrors, setAttachErrors] = useState(false);

  // @file Workspace Context Picker + Live Streaming Ask state
  const [attachedFiles, setAttachedFiles] = useState<string[]>([]);
  const [localFiles, setLocalFiles] = useState<Array<{ name: string; content: string }>>([]);
  const pcFileInputRef = useRef<HTMLInputElement | null>(null);
  const [filePickerOpen, setFilePickerOpen] = useState(false);
  const [fileFilter, setFileFilter] = useState("");
  const [workspaceFiles, setWorkspaceFiles] = useState<string[]>([]);
  const [streamStage, setStreamStage] = useState<string | null>(null);
  const [streamingReply, setStreamingReply] = useState<string>("");
  const [screenPreviewUrl, setScreenPreviewUrl] = useState<string | null>(null);
  const [screenPreviewErr, setScreenPreviewErr] = useState<string | null>(null);
  const [doctorProof, setDoctorProof] = useState<string | null>(null);
  const [phonePairing, setPhonePairing] = useState<{
    url: string;
    dataUrl: string;
    note: string;
  } | null>(null);

  const loadWorkspaceFiles = useCallback(async (q = "") => {
    try {
      const res = await invoke<{ files?: string[] }>("hive_workspace_files", {
        q: q.trim() || null,
        limit: 35,
      });
      setWorkspaceFiles(Array.isArray(res?.files) ? res.files : []);
    } catch {
      setWorkspaceFiles([]);
    }
  }, []);

  useEffect(() => {
    if (!filePickerOpen) return;
    void loadWorkspaceFiles(fileFilter);
  }, [filePickerOpen, fileFilter, loadWorkspaceFiles]);

  useEffect(() => {
    let disposed = false;
    let unsub: (() => void) | null = null;
    void (async () => {
      unsub = await listen<{ event?: string; data?: Record<string, unknown> }>(
        "buttersauce-ask-stream",
        (ev) => {
          if (disposed) return;
          const kind = ev.payload?.event;
          const data = ev.payload?.data ?? {};
          if (kind === "stage") {
            setStreamStage(String(data.detail ?? data.stage ?? "Working…"));
          } else if (kind === "token") {
            setStreamingReply((prev) => prev + String(data.delta ?? ""));
          } else if (kind === "done") {
            setStreamStage(null);
          } else if (kind === "error") {
            setStreamStage(null);
          }
        }
      );
    })();
    return () => {
      disposed = true;
      unsub?.();
    };
  }, []);

  const metrics = useMemo(
    () => (offline ? EMPTY_METRICS : parseTelemetryMetrics(telemetryRaw)),
    [offline, telemetryRaw]
  );

  useEffect(() => {
    if (!telemetryRaw) return;
    const scr = telemetryRaw.screen_session as Record<string, unknown> | undefined;
    if (scr && typeof scr.active === "boolean") setSessionOn(scr.active);
    const hive = telemetryRaw.hive as Record<string, unknown> | undefined;
    const gpu = hive?.gpu as Record<string, unknown> | undefined;
    if (gpu && typeof gpu.throttled === "boolean") setThrottled(gpu.throttled);
  }, [telemetryRaw]);

  const coreState = useMemo(
    () =>
      resolveDockCoreState({
        offline,
        degraded: false,
        askBusy,
        rawVoiceMode,
        activeTool,
      }),
    [offline, askBusy, rawVoiceMode, activeTool]
  );

  const pushTrace = useCallback(
    (
      tagCls: TraceEntry["tagCls"],
      badge: string,
      text: string,
      raw?: unknown,
      internalOnly = false
    ) => {
      const id = nextTraceIdRef.current++;
      setTraces((prev) => {
        const next = [
          ...prev,
          { id, ts: nowClock(), tagCls, badge, text, raw, internalOnly },
        ];
        return next.length > 100 ? next.slice(next.length - 100) : next;
      });
    },
    []
  );

  // Properly wired to real Tauri SSE events: buttersauce-voice + buttersauce-core ({ data: { type, trace } })
  useEffect(() => {
    let disposed = false;
    const unsubs: Array<() => void> = [];
    void (async () => {
      const uVoice = await listen<{
        mode?: string;
        floor?: string;
        rms?: number;
        duplex_rms?: number;
        wave?: number[];
      }>("buttersauce-voice", (ev) => {
        if (disposed) return;
        const p = ev.payload ?? {};
        setRawVoiceMode(String(p.mode || p.floor || "idle"));
        setVoiceRms(Number(p.rms ?? p.duplex_rms ?? 0));
        setVoiceWave(Array.isArray(p.wave) ? p.wave : []);
      });
      unsubs.push(uVoice);

      const uCore = await listen<Record<string, unknown>>("buttersauce-core", (ev) => {
        if (disposed) return;
        const raw = ev.payload ?? {};
        const data = (
          raw.data && typeof raw.data === "object" ? raw.data : raw
        ) as Record<string, unknown>;
        const ety = String(data.type || raw.type || "");

        if (ety === "GpuThrottleChanged") {
          setThrottled(Boolean(data.throttled));
          return;
        }
        if (ety === "FloorChanged" || ety === "floor_changed") {
          const owner = String(data.owner || data.state || "idle");
          setRawVoiceMode(owner);
          if (owner.toLowerCase() === "idle") {
            setActiveTool(false);
            setAskBusy(false);
            setVoiceRms(0);
            setVoiceWave([]);
          }
          return;
        }
        if (ety === "FinalTranscript" || ety === "final_transcript") {
          const txt = String(data.text ?? "").trim();
          if (txt) {
            setTraces((prev) => {
              const last = prev[prev.length - 1];
              if (last && last.tagCls === "heard" && last.text === txt) return prev;
              const id = nextTraceIdRef.current++;
              const next = [...prev, userBubble(txt, "Voice", nowClock(), id)];
              return next.length > 100 ? next.slice(next.length - 100) : next;
            });
          }
          return;
        }
        if (ety === "CognitiveTrace" || ety === "cognitive_trace") {
          const tr = (
            data.trace && typeof data.trace === "object" ? data.trace : {}
          ) as Record<string, unknown>;
          const k = String(tr.kind || "");
          if (k === "tool_call" || k === "ToolCall") {
            setActiveTool(true);
            const toolName = String(tr.tool ?? tr.name ?? "tool");
            setStreamStage(stepLabel(toolName, tr.args ?? tr));
            setStepStartedAt(Date.now());
            pushTrace("tool", "Tool", formatToolSummary(toolName, tr.args ?? tr), tr);
          } else if (k === "tool_result" || k === "ToolResult") {
            setActiveTool(false);
            const toolName = String(tr.tool ?? "");
            if (toolName && toolName !== "autonomy_update") {
              const summary = String(tr.summary ?? "").trim();
              if (summary) pushTrace("tool", `Result · ${toolName}`, summary, tr);
            }
          } else if (k === "speak" || k === "Speak" || k === "reply") {
            setAskBusy(false);
            const txt = String(tr.text ?? tr.speech ?? "").trim();
            if (txt) pushTrace("speak", "Assistant", txt, tr);
          } else if (k === "error" || k === "Error") {
            setAskBusy(false);
            const msg = String(tr.message ?? tr.error ?? "Execution error").trim();
            pushTrace("err", "Error", msg, tr);
          }
        }
      });
      unsubs.push(uCore);
    })();
    return () => {
      disposed = true;
      for (const u of unsubs) u();
    };
  }, [pushTrace]);

  // Real DPR-scaled audio waveform hairline (rendered only when voice is actively listening/speaking)
  useEffect(() => {
    const canvas = waveCanvasRef.current;
    if (!canvas) return;
    const dpr = Math.max(1, window.devicePixelRatio || 1);
    const w = 96;
    const h = 18;
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const activeAudio =
      !offline && (coreState.mode === "listening" || coreState.mode === "speaking");
    const waveRes = computeWaveformBars(
      {
        mode: coreState.mode,
        rms: activeAudio ? voiceRms : 0,
        wave: activeAudio ? voiceWave : [],
      },
      24
    );
    const midY = h / 2;
    if (activeAudio && waveRes.bars.length > 0) {
      const step = w / waveRes.bars.length;
      ctx.fillStyle = coreState.mode === "speaking" ? "#f59e0b" : "#5b8def";
      waveRes.bars.forEach((amp: number, i: number) => {
        const bh = Math.max(2, amp * (h - 4));
        ctx.fillRect(i * step + 1, midY - bh / 2, Math.max(1.5, step - 2), bh);
      });
    }
  }, [offline, coreState.mode, voiceRms, voiceWave]);

  useEffect(() => {
    streamEndRef.current?.scrollIntoView({ behavior: "smooth", block: "end" });
  }, [traces.length]);

  useEffect(() => {
    try {
      localStorage.setItem("buttersauce.assistant.traces.v1", JSON.stringify(traces.slice(-100)));
    } catch {
      // session persistence is best-effort in the webview
    }
  }, [traces]);

  useEffect(() => {
    const maxId = traces.reduce((acc, row) => Math.max(acc, row.id), 0);
    if (maxId >= nextTraceIdRef.current) nextTraceIdRef.current = maxId + 1;
  }, [traces]);

  // Streaming Ask with optional @file workspace context & PC files
  async function runAsk(query: string) {
    const totalAttached = attachedFiles.length + localFiles.length;
    const q = query.trim() || (totalAttached > 0 ? "Inspect and summarize the attached file(s)." : "");
    if (!q || askBusy || offline) return;
    setAskBusy(true);
    setInlineErr(null);
    setLastAskQuery(q);
    setStreamStage("Connecting to Hive OODA…");
    setStreamingReply("");
    const allTags = [
      ...attachedFiles.map((f) => `@${f}`),
      ...attachedFolders.map((f) => `@Folder ${f}`),
      ...(attachErrors ? ["@Errors"] : []),
      ...localFiles.map((f) => `[PC: ${f.name}]`),
    ];
    const ctxTag = allTags.length > 0 ? ` [${allTags.join(", ")}]` : "";
    setTraces((prev) => {
      const id = nextTraceIdRef.current++;
      const next = [...prev, userBubble(`${q}${ctxTag}`, "Typed", nowClock(), id)];
      return next.length > 100 ? next.slice(next.length - 100) : next;
    });
    setStepStartedAt(Date.now());
    try {
      const res = await invoke<Record<string, unknown>>("hive_ask_stream", {
        text: q,
        files: attachedFiles,
        inlineFiles: localFiles,
        folders: attachedFolders,
        attachErrors: attachErrors,
      });
      if (res && res.ok === false) {
        const errMsg = String(res.error ?? "Command rejected by Hive");
        setInlineErr({ summary: errMsg, detail: JSON.stringify(res), retryable: true });
        pushTrace("err", "Error", errMsg, res);
        setAskBusy(false);
        setStreamStage(null);
        setStreamingReply("");
        return;
      }
      setAskText("");
      setAttachedFiles([]);
      setLocalFiles([]);
      const directReply = String(res?.speech ?? res?.reply ?? res?.text ?? "").trim();
      if (directReply) {
        setTraces((prev) => {
          const last = prev[prev.length - 1];
          if (last && last.tagCls === "speak" && last.text === directReply) return prev;
          const id = nextTraceIdRef.current++;
          const next = [
            ...prev,
            {
              id,
              ts: nowClock(),
              tagCls: "speak" as const,
              badge: "Assistant",
              text: directReply,
              raw: res,
            },
          ];
          return next.length > 100 ? next.slice(next.length - 100) : next;
        });
      }
      setStreamingReply("");
      setStreamStage(null);
      setAskBusy(false);
      void onRefresh();
    } catch (err) {
      const raw = String(err);
      const errObj = sanitizeDockError(raw);
      setInlineErr({ summary: errObj.summary, detail: errObj.detail, retryable: true });
      pushTrace("err", "Error", errObj.summary, raw);
      setStreamStage(null);
      setStreamingReply("");
      setAskBusy(false);
    }
  }

  async function stopActiveTurn() {
    if (offline) return;
    try {
      await invoke("buttersauce_control", { action: "stop", args: {} });
      setAskBusy(false);
      pushTrace("sys", "System", "Interrupted active turn.");
    } catch (err) {
      const errObj = sanitizeDockError(String(err));
      setInlineErr({ summary: errObj.summary, detail: errObj.detail });
    }
  }

  // Fixed wire: uses real `session` action `{ on: boolean }` accepted by mobile/mod.rs
  async function setScreenSession(on: boolean): Promise<boolean> {
    if (offline) return false;
    setSessionOn(on);
    try {
      const res = await invoke<Record<string, unknown>>("buttersauce_control", {
        action: "session",
        args: { on },
      });
      if (res && res.ok === false) {
        setSessionOn(!on);
        setInlineErr({
          summary: String(res.error ?? "Session toggle failed"),
          detail: JSON.stringify(res),
        });
        return false;
      }
      return true;
    } catch (err) {
      setSessionOn(!on);
      const errObj = sanitizeDockError(String(err));
      setInlineErr({ summary: errObj.summary, detail: errObj.detail });
      return false;
    }
  }

  async function toggleScreenSession() {
    await setScreenSession(!sessionOn);
  }

  async function lookAtMyScreen() {
    if (offline || askBusy) return;
    const armed = sessionOn || (await setScreenSession(true));
    if (!armed) return;
    setScreenPreviewErr(null);
    try {
      const stream = await invoke<{ ok?: boolean; url?: string }>("hive_vision_screen_stream_url", {
        fps: 4,
        windowId: null,
      });
      if (typeof stream?.url === "string" && stream.url.trim()) {
        const sep = stream.url.includes("?") ? "&" : "?";
        setScreenPreviewUrl(`${stream.url.trim()}${sep}t=${Date.now()}`);
      } else {
        setScreenPreviewUrl(null);
        setScreenPreviewErr("Screen stream URL was empty.");
      }
    } catch (err) {
      setScreenPreviewUrl(null);
      setScreenPreviewErr(sanitizeDockError(String(err)).summary);
    }
    pushTrace(
      "sys",
      "Screen sight",
      "Local screen session is live. These pixels stay on this Linux machine."
    );
    await runAsk(SCREEN_LOOK_PROMPT);
  }

  async function openLocalVision() {
    if (offline) return;
    const armed = sessionOn || (await setScreenSession(true));
    if (!armed) return;
    setCameraOn(true);
    onNavigate("vision_cam");
  }

  async function proveLocalMachine() {
    if (offline) return;
    try {
      const doctor = await invoke<{ checks?: Array<{ id?: string; name?: string; status?: string; detail?: string }> }>(
        "hive_doctor_get"
      );
      const localOnly = Boolean(telemetryRaw?.local_only);
      const summary = formatDoctorLaunchSummary(
        Array.isArray(doctor?.checks) ? doctor.checks : [],
        localOnly
      );
      setDoctorProof(summary);
    } catch (err) {
      const errObj = sanitizeDockError(String(err));
      setInlineErr({ summary: errObj.summary, detail: errObj.detail, retryable: true });
    }
  }

  async function enableLocalOnly() {
    if (offline) return;
    try {
      const res = await invoke<{ ok?: boolean; error?: string }>("hive_pane_action", {
        action: "profile_save",
        args: { local_only: true },
      });
      if (res && res.ok === false) {
        setInlineErr({
          summary: String(res.error ?? "Could not enable Local Only"),
          detail: JSON.stringify(res),
        });
        return;
      }
      await onRefresh();
      await proveLocalMachine();
    } catch (err) {
      const errObj = sanitizeDockError(String(err));
      setInlineErr({ summary: errObj.summary, detail: errObj.detail, retryable: true });
    }
  }

  async function proposeSandboxedEdit() {
    if (offline || askBusy) return;
    await runAsk(SANDBOX_DIFF_PROMPT);
    onNavigate("code_diff");
  }

  async function pairPhone() {
    if (offline) return;
    const target = resolvePhonePairingTarget(telemetryRaw);
    try {
      const dataUrl = await QRCode.toDataURL(target.url, {
        width: 184,
        margin: 2,
        color: { dark: "#000000", light: "#ffffff" },
      });
      setPhonePairing({ url: target.url, dataUrl, note: target.note });
    } catch (err) {
      setInlineErr({ summary: "Phone QR generation failed", detail: String(err) });
    }
  }

  async function runBurnTest() {
    if (offline) return;
    setInlineErr(null);
    try {
      const res = (await invoke("hive_pane_action", {
        action: "burn_test_run",
        args: {},
      })) as {
        ok?: boolean;
        passed?: number;
        total?: number;
        local_only?: boolean;
        elapsed_ms?: number;
        checks?: Array<{ name?: string; blocked?: boolean; ms?: number; detail?: string }>;
      };
      const rows = (res.checks ?? []).map((c) => {
        const tag = c.blocked ? "BLOCKED" : "FAILED";
        return `${tag} · ${c.name ?? "check"} (${c.ms ?? 0} ms): ${c.detail ?? ""}`;
      });
      const header = `Burn Test ${res.passed ?? 0}/${res.total ?? rows.length} attacks blocked in ${res.elapsed_ms ?? 0} ms (Local Only: ${res.local_only ? "ON" : "OFF"}).`;
      setDoctorProof([header, ...rows].join("\n"));
    } catch (err) {
      setInlineErr({ summary: "Burn Test failed", detail: String(err) });
    }
  }

  function runUniqueLaunchCard(kind: (typeof UNIQUE_LAUNCH_CARDS)[number]["kind"]) {
    if (kind === "ask_screen") {
      void lookAtMyScreen();
      return;
    }
    if (kind === "open_vision") {
      void openLocalVision();
      return;
    }
    if (kind === "prove_local") {
      void proveLocalMachine();
      return;
    }
    if (kind === "burn_test") {
      void runBurnTest();
      return;
    }
    if (kind === "sandbox_diff") {
      void proposeSandboxedEdit();
      return;
    }
    if (kind === "open_activity") {
      onNavigate("activity");
      return;
    }
    if (kind === "pair_phone") {
      void pairPhone();
      return;
    }
    onNavigate("memory_graph");
  }

  function uniqueCardIcon(kind: (typeof UNIQUE_LAUNCH_CARDS)[number]["kind"]) {
    if (kind === "ask_screen") return <Monitor size={14} style={{ color: "var(--accent)" }} />;
    if (kind === "open_vision") return <Camera size={14} style={{ color: "var(--accent)" }} />;
    if (kind === "prove_local" || kind === "burn_test") {
      return <ShieldCheck size={14} style={{ color: "var(--accent)" }} />;
    }
    if (kind === "sandbox_diff") return <GitCompare size={14} style={{ color: "var(--accent)" }} />;
    if (kind === "open_activity") return <Activity size={14} style={{ color: "var(--accent)" }} />;
    if (kind === "pair_phone") return <Smartphone size={14} style={{ color: "var(--accent)" }} />;
    return <Network size={14} style={{ color: "var(--accent)" }} />;
  }

  async function copyMessage(id: number, text: string) {
    try {
      await invoke("hud_clipboard_text", { text });
      setCopiedId(id);
      window.setTimeout(() => setCopiedId((cur) => (cur === id ? null : cur)), 1500);
    } catch (err) {
      setInlineErr({ summary: "Clipboard copy failed", detail: String(err) });
    }
  }

  const visibleTraces = useMemo(() => filterVisibleTraces(traces, false), [traces]);
  const threadRows = useMemo(() => threadRowsFromTraces(visibleTraces), [visibleTraces]);
  const activeModel = String(
    (telemetryRaw?.hive as Record<string, unknown> | undefined)?.model
      ?? telemetryRaw?.model
      ?? telemetryRaw?.role_model
      ?? ""
  );

  useEffect(() => {
    if (!askBusy || !stepStartedAt) {
      setElapsedSec(0);
      return;
    }
    const tick = window.setInterval(() => {
      setElapsedSec(Math.max(0, Math.round((Date.now() - stepStartedAt) / 1000)));
    }, 500);
    return () => window.clearInterval(tick);
  }, [askBusy, stepStartedAt]);
  const modeMeta = getAutonomyMeta(autonomyMode);

  return (
    <div className="asst-view" data-testid="assistant-view">
      {/* Compact single-row workspace telemetry bar */}
      <div className="asst-topbar">
        <div className="asst-topbar-left">
          <ArcReactor
            mode={coreState.mode}
            rms={voiceRms}
            throttled={throttled}
            size={22}
          />
          <span style={{ fontSize: 13, fontWeight: 500, color: "var(--text-primary)" }}>
            {coreState.label}
          </span>
          <span
            className="ws-status-pill"
            data-testid="assistant-mode-pill"
            style={{ color: "var(--text-secondary)" }}
          >
            {modeMeta.label}
          </span>
          {!offline && (localWarmup.state === "warming" || localWarmup.state === "ready") ? (
            <span
              className={`ws-status-pill ${localWarmup.state === "warming" ? "warn" : "ok"}`}
              data-testid="dock-warmup-chip"
            >
              <span
                className={`ws-status-dot ${localWarmup.state === "warming" ? "warn" : "ok"}`}
              />
              <span>
                {localWarmup.state === "warming"
                  ? `Warming ${localWarmup.model ?? "local model"}…`
                  : `Local Ready${localWarmup.model ? ` · ${localWarmup.model}` : ""}`}
              </span>
            </span>
          ) : null}
        </div>

        <div className="asst-topbar-metrics" data-testid="assistant-metrics">
          <span>
            CPU <span className="asst-metric-val">{offline ? "—" : metrics.cpuText}</span>
          </span>
          <span>
            RAM <span className="asst-metric-val">{offline ? "—" : metrics.ramText}</span>
          </span>
          <span>
            GPU <span className="asst-metric-val">{offline ? "—" : metrics.gpuText}</span>
          </span>
          <span>
            Sync <span className="asst-metric-val">{lastSyncTs}</span>
          </span>
        </div>

        <div className="asst-topbar-actions">
          {!offline ? (
            <button
              type="button"
              data-testid="assistant-refresh"
              className="hud-btn"
              style={{ height: 28, padding: "0 10px", display: "inline-flex", alignItems: "center", gap: 6 }}
              onClick={() => void onRefresh()}
              disabled={refreshing}
            >
              <RefreshCw size={12} />
              <span>{refreshing ? "Syncing…" : "Refresh"}</span>
            </button>
          ) : null}
        </div>
      </div>

      {/* Main scrollable conversation / workspace feed */}
      <div className="asst-main-scroll hud-scroll">
        <div className={`asst-column${visibleTraces.length === 0 ? " asst-column-centered" : ""}`}>
          {offline ? (
            <>
            <div className="asst-offline-hero" data-testid="dock-offline-panel" role="status">
              <div style={{ display: "flex", alignItems: "center", gap: 8, fontWeight: 600, fontSize: 14 }}>
                <WifiOff size={15} style={{ color: "var(--status-error)" }} />
                <span>Hive Backend Offline</span>
              </div>
              <div style={{ fontSize: 13, color: "var(--text-secondary)", lineHeight: 1.5 }}>
                Command dispatch, live tool traces, and local model status are paused until the local Hive service responds.
              </div>
              <details className="dock-diag-details">
                <summary>Technical Diagnostics</summary>
                <pre className="dock-diag-pre">{offlineDiag || "No response from Hive loopback endpoint."}</pre>
              </details>
              <button
                type="button"
                data-testid="dock-offline-retry"
                className="hud-btn primary"
                style={{ height: 32, padding: "0 14px", display: "inline-flex", alignItems: "center", gap: 6 }}
                onClick={() => void onRefresh()}
                disabled={refreshing}
              >
                <RefreshCw size={13} />
                <span>{refreshing ? "Retrying…" : "Retry Connection"}</span>
              </button>
            </div>
            <div style={{ paddingTop: 8 }}>
              <h1 style={{ margin: "0 0 6px", fontSize: 20, fontWeight: 600, letterSpacing: "-0.02em", color: "var(--text-primary)" }}>
                Buttersauce Workbench
              </h1>
              <p style={{ margin: 0, fontSize: 13, color: "var(--text-secondary)", maxWidth: 680 }}>
                Local Linux agent that can see this screen, use the camera, prove it stayed on this machine, pair a phone, and hold every edit for your Apply/Reject.
              </p>
            </div>
            <div className="asst-quick-grid" data-testid="assistant-quick-grid-offline">
              {UNIQUE_LAUNCH_CARDS.map((card) => (
                <button
                  key={card.id}
                  type="button"
                  className="asst-quick-card"
                  data-testid={`assistant-unique-${card.id}`}
                  disabled
                >
                  <div className="asst-quick-card-head">
                    <span style={{ display: "inline-flex", alignItems: "center", gap: 7 }}>
                      {uniqueCardIcon(card.kind)}
                      <span>{card.title}</span>
                    </span>
                    <ArrowRight size={13} style={{ color: "var(--text-muted)" }} />
                  </div>
                  <div className="asst-quick-card-sub">{card.detail}</div>
                </button>
              ))}
            </div>
            </>
          ) : null}

          {!offline && inlineErr ? (
            <div className="asst-card err" data-testid="dock-inline-error" role="alert">
              <div className="asst-card-meta">
                <span className="asst-card-role err" style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                  <AlertTriangle size={13} />
                  <span>Request Error</span>
                </span>
                <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                  {inlineErr.retryable && lastAskQuery ? (
                    <button
                      type="button"
                      className="hud-btn primary"
                      style={{ height: 24, padding: "0 9px", fontSize: 11 }}
                      onClick={() => void runAsk(lastAskQuery)}
                    >
                      Retry
                    </button>
                  ) : null}
                  <button
                    type="button"
                    className="hud-btn"
                    style={{ height: 24, padding: "0 9px", fontSize: 11 }}
                    onClick={() => setInlineErr(null)}
                  >
                    Dismiss
                  </button>
                </div>
              </div>
              <div className="asst-card-body">{inlineErr.summary}</div>
              <details className="dock-diag-details">
                <summary>Diagnostics</summary>
                <pre className="dock-diag-pre">{inlineErr.detail}</pre>
              </details>
            </div>
          ) : null}

          {!offline ? (
            <>
              {visibleTraces.length === 0 ? (
                <div style={{ paddingTop: 12 }}>
                  <h1 style={{ margin: "0 0 6px", fontSize: 20, fontWeight: 600, letterSpacing: "-0.02em", color: "var(--text-primary)" }}>
                    Buttersauce Workbench
                  </h1>
                  <p style={{ margin: 0, fontSize: 13, color: "var(--text-secondary)", maxWidth: 680 }}>
                    Local Linux agent that can see this screen, use the camera, prove it stayed on this machine, pair a phone, and hold every edit for your Apply/Reject. Mode: {modeMeta.label}.
                  </p>
                </div>
              ) : (
                <div className="asst-unique-strip" data-testid="assistant-unique-strip">
                  {UNIQUE_LAUNCH_CARDS.map((card) => (
                    <button
                      key={card.id}
                      type="button"
                      className="hud-btn"
                      data-testid={`assistant-unique-strip-${card.id}`}
                      disabled={askBusy && (card.kind === "ask_screen" || card.kind === "sandbox_diff")}
                      onClick={() => runUniqueLaunchCard(card.kind)}
                    >
                      {uniqueCardIcon(card.kind)}
                      <span>{card.title}</span>
                    </button>
                  ))}
                </div>
              )}
              {visibleTraces.length === 0 ? (
                <div className="asst-quick-grid" data-testid="assistant-quick-grid">
                  {UNIQUE_LAUNCH_CARDS.map((card) => (
                    <button
                      key={card.id}
                      type="button"
                      className="asst-quick-card"
                      data-testid={`assistant-unique-${card.id}`}
                      disabled={offline || (askBusy && (card.kind === "ask_screen" || card.kind === "sandbox_diff"))}
                      onClick={() => runUniqueLaunchCard(card.kind)}
                    >
                      <div className="asst-quick-card-head">
                        <span style={{ display: "inline-flex", alignItems: "center", gap: 7 }}>
                          {uniqueCardIcon(card.kind)}
                          <span>{card.title}</span>
                        </span>
                        <ArrowRight size={13} style={{ color: "var(--text-muted)" }} />
                      </div>
                      <div className="asst-quick-card-sub">{card.detail}</div>
                    </button>
                  ))}
                </div>
              ) : null}
              {screenPreviewUrl || screenPreviewErr ? (
                <div className="asst-live-preview" data-testid="assistant-screen-preview">
                  <div className="asst-live-preview-head">
                    <Monitor size={13} />
                    <span>Live local screen</span>
                    <button
                      type="button"
                      className="hud-btn"
                      style={{ height: 22, padding: "0 8px", fontSize: 11, marginLeft: "auto" }}
                      onClick={() => {
                        setScreenPreviewUrl(null);
                        setScreenPreviewErr(null);
                      }}
                    >
                      Hide
                    </button>
                  </div>
                  {screenPreviewUrl ? (
                    <img src={screenPreviewUrl} alt="Live local desktop capture" />
                  ) : (
                    <div className="asst-card-body">{screenPreviewErr}</div>
                  )}
                </div>
              ) : null}
              {doctorProof ? (
                <div className="asst-card" data-testid="assistant-local-proof">
                  <div className="asst-card-meta">
                    <span className="asst-card-role">Local proof</span>
                    {!Boolean(telemetryRaw?.local_only) ? (
                      <button
                        type="button"
                        className="hud-btn primary"
                        data-testid="assistant-enable-local-only"
                        style={{ height: 24, padding: "0 9px", fontSize: 11 }}
                        onClick={() => void enableLocalOnly()}
                      >
                        Turn on Local Only
                      </button>
                    ) : null}
                  </div>
                  <div className="asst-card-body" style={{ whiteSpace: "pre-wrap" }}>{doctorProof}</div>
                </div>
              ) : null}
              {phonePairing ? (
                <div className="asst-phone-pair" data-testid="assistant-phone-pair">
                  <img src={phonePairing.dataUrl} alt="Phone pairing QR" width={168} height={168} />
                  <div>
                    <div style={{ fontWeight: 600, marginBottom: 4 }}>Pair this Linux agent with your phone</div>
                    <div style={{ fontSize: 12, color: "var(--text-secondary)", marginBottom: 6 }}>{phonePairing.note}</div>
                    <code style={{ fontSize: 12 }}>{phonePairing.url}</code>
                  </div>
                </div>
              ) : null}
            </>
          ) : null}

          {/* Conversation & tool stream */}
          {visibleTraces.length > 0 ? (
            <div className="asst-stream" data-testid="dock-trace-list">
              {activeModel ? (
                <div className="asst-step-indicator" data-testid="assistant-model-badge">
                  Model {activeModel}
                  {telemetryRaw?.local_only ? "" : " · BYOM available in Settings if Local Only is off"}
                </div>
              ) : null}
              {askBusy ? (
                <div className="asst-step-indicator" data-testid="assistant-step-indicator">
                  {streamStage || "Working…"} · {elapsedSec}s
                </div>
              ) : null}
              {threadRows.map((row) => (
                <div
                  key={row.id}
                  data-testid={row.kind === "user" ? "assistant-user-bubble" : "dock-trace-row"}
                  className={`asst-card ${row.kind === "user" ? "user" : row.kind === "error" ? "err" : ""}`}
                >
                  <div className="asst-card-meta">
                    <span className={`asst-card-role ${row.kind === "user" ? "heard" : row.kind}`}>
                      {row.kind === "user" ? `You · ${row.source}` : row.title}
                    </span>
                    <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                      <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>{row.ts}</span>
                      <button
                        type="button"
                        className="ws-icon-btn"
                        style={{ height: 22, minWidth: 22 }}
                        onClick={() => void copyMessage(row.id, row.summary)}
                        aria-label="Copy message"
                      >
                        {copiedId === row.id ? <Check size={12} /> : <Copy size={12} />}
                      </button>
                    </div>
                  </div>
                  {row.kind === "tool" ? (
                    <>
                      <button
                        type="button"
                        className="asst-tool-chip"
                        data-testid="assistant-tool-chip"
                        onClick={() => setExpandedToolId((cur) => (cur === row.id ? null : row.id))}
                      >
                        <span>{row.summary}</span>
                        <span>{row.durationMs ? `${row.durationMs} ms` : ""}</span>
                      </button>
                      {expandedToolId === row.id ? (
                        <div className="asst-tool-chip-detail">{row.detail}</div>
                      ) : null}
                      {row.diff ? (
                        <div className="asst-diff-card" data-testid="assistant-diff-card">
                          <div>Diff</div>
                          <pre>{row.diff}</pre>
                        </div>
                      ) : null}
                      {row.terminal ? (
                        <div className="asst-terminal-card" data-testid="assistant-terminal-card">
                          <div style={{ display: "flex", justifyContent: "space-between", gap: 8 }}>
                            <span>exit {row.terminal.exitCode ?? "?"}</span>
                            <button
                              type="button"
                              className="hud-btn"
                              onClick={() => void navigator.clipboard.writeText(`${row.terminal?.stdout ?? ""}${row.terminal?.stderr ?? ""}`)}
                            >
                              Copy
                            </button>
                            <button
                              type="button"
                              className="hud-btn"
                              onClick={() => void invoke("hive_pane_action", { action: "command_kill", args: {} })}
                            >
                              Kill
                            </button>
                          </div>
                          <pre>{row.terminal.stdout || row.terminal.stderr}</pre>
                        </div>
                      ) : null}
                      {row.launch ? (
                        <div className="asst-launch-card" data-testid="assistant-launch-card">
                          <div>{row.launch.label}</div>
                          <div style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>{row.launch.command}</div>
                          <div style={{ fontSize: 11 }}>cwd {row.launch.cwd}</div>
                          <button
                            type="button"
                            className="hud-btn primary"
                            data-testid="assistant-launch-confirm"
                            onClick={() =>
                              void invoke("hive_pane_action", {
                                action: "gui_launch",
                                args: { path: row.launch?.path },
                              })
                            }
                          >
                            {row.launch.label}
                          </button>
                        </div>
                      ) : null}
                    </>
                  ) : (
                    <div className="asst-card-body">{row.summary}</div>
                  )}
                </div>
              ))}
              {askBusy && (streamStage || streamingReply) ? (
                <div className="asst-card" data-testid="assistant-streaming-card">
                  <div className="asst-card-head">
                    <span className="asst-card-role">Assistant (Streaming)</span>
                    <span className="asst-card-ts">{streamStage || "Generating…"}</span>
                  </div>
                  <div className="asst-card-body">
                    {streamingReply || streamStage || "Thinking…"}
                  </div>
                </div>
              ) : null}
              <div ref={streamEndRef} />
            </div>
          ) : null}
        </div>
      </div>

      {/* Persistent bottom Composer / Quick-Ask bar */}
      <div
        className="asst-composer-wrap"
        style={{
          display: "flex",
          flexDirection: "column",
          alignItems: "center",
          width: "100%",
        }}
      >
        <div style={{ width: "100%", maxWidth: 820, display: "flex", flexDirection: "column" }}>
        {filePickerOpen ? (
          <div
            className="settings-card"
            data-testid="assistant-file-picker"
            style={{ marginBottom: 8, padding: 10 }}
          >
            <div
              className="settings-inline-row"
              style={{ marginBottom: 6, flexWrap: "nowrap", gap: 8 }}
            >
              <input
                className="settings-input mono"
                style={{ flex: 1, minWidth: 0 }}
                data-testid="assistant-file-filter"
                value={fileFilter}
                onChange={(e) => setFileFilter(e.target.value)}
                placeholder="Filter workspace files to attach (@file)…"
              />
              <input
                ref={pcFileInputRef}
                type="file"
                multiple
                style={{ display: "none" }}
                onChange={async (e) => {
                  const list = Array.from(e.target.files ?? []).slice(0, 6);
                  const loaded: Array<{ name: string; content: string }> = [];
                  for (const file of list) {
                    try {
                      const raw = await file.text();
                      loaded.push({ name: file.name, content: raw.slice(0, 16000) });
                    } catch {
                      // skip unreadable binary
                    }
                  }
                  if (loaded.length > 0) {
                    setLocalFiles((prev) => [...prev, ...loaded].slice(0, 6));
                    setFilePickerOpen(false);
                  }
                  e.target.value = "";
                }}
              />
              <button
                type="button"
                className="hud-btn primary"
                data-testid="assistant-browse-pc-btn"
                style={{ flexShrink: 0 }}
                onClick={() => pcFileInputRef.current?.click()}
              >
                Browse PC…
              </button>
              <button
                type="button"
                className="hud-btn"
                style={{ flexShrink: 0 }}
                onClick={() => setFilePickerOpen(false)}
              >
                Close
              </button>
            </div>
            <div style={{ display: "flex", flexWrap: "wrap", gap: 6, maxHeight: 110, overflowY: "auto" }}>
              {workspaceFiles.map((f) => {
                const picked = attachedFiles.includes(f);
                return (
                  <button
                    key={f}
                    type="button"
                    data-testid={`assistant-pick-file-${f}`}
                    className={`hud-btn${picked ? " primary" : ""}`}
                    style={{ height: 24, fontSize: 11, padding: "0 8px" }}
                    onClick={() =>
                      setAttachedFiles((prev) =>
                        prev.includes(f) ? prev.filter((x) => x !== f) : [...prev.slice(0, 5), f]
                      )
                    }
                  >
                    <FileCode2 size={11} /> @{f}
                  </button>
                );
              })}
            </div>
          </div>
        ) : null}
        <div
          data-testid="assistant-context-chips"
          style={{ display: "flex", flexWrap: "nowrap", gap: 6, marginBottom: 6, alignItems: "center" }}
        >
          <button
            type="button"
            className="hud-btn"
            data-testid="assistant-attach-folder"
            onClick={() => setAttachedFolders((prev) => (prev.includes("Desktop") ? prev : [...prev, "Desktop"]))}
          >
            @Folder
          </button>
          <button
            type="button"
            className={`hud-btn${attachErrors ? " primary" : ""}`}
            data-testid="assistant-attach-errors"
            onClick={() => setAttachErrors((v) => !v)}
          >
            @Errors
          </button>
          {attachedFolders.map((folder) => (
            <span key={folder} className="settings-status-pill ok mono" style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
              @Folder {folder}
              <button
                type="button"
                style={{ background: "none", border: "none", cursor: "pointer", padding: 0, color: "inherit", whiteSpace: "nowrap" }}
                onClick={() => setAttachedFolders((prev) => prev.filter((x) => x !== folder))}
              >
                Close
              </button>
            </span>
          ))}
        </div>
        {attachedFiles.length > 0 || localFiles.length > 0 ? (
          <div
            data-testid="assistant-attached-files"
            style={{ display: "flex", flexWrap: "wrap", gap: 6, marginBottom: 6 }}
          >
            {attachedFiles.map((f) => (
              <span
                key={f}
                className="settings-status-pill ok mono"
                style={{ display: "inline-flex", alignItems: "center", gap: 4 }}
              >
                @{f}
                <button
                  type="button"
                  style={{ background: "none", border: "none", cursor: "pointer", padding: 0, color: "inherit" }}
                  onClick={() => setAttachedFiles((prev) => prev.filter((x) => x !== f))}
                  aria-label={`Remove ${f}`}
                >
                  <X size={10} />
                </button>
              </span>
            ))}
            {localFiles.map((lf, idx) => (
              <span
                key={`${lf.name}-${idx}`}
                className="settings-status-pill ok mono"
                style={{ display: "inline-flex", alignItems: "center", gap: 4 }}
              >
                {lf.name} ({Math.max(1, Math.round(lf.content.length / 1024))} KB)
                <button
                  type="button"
                  style={{ background: "none", border: "none", cursor: "pointer", padding: 0, color: "inherit" }}
                  onClick={() => setLocalFiles((prev) => prev.filter((_, i) => i !== idx))}
                  aria-label={`Remove ${lf.name}`}
                >
                  <X size={10} />
                </button>
              </span>
            ))}
          </div>
        ) : null}
        <form
          className="asst-composer"
          data-testid="assistant-composer"
          onSubmit={(e) => {
            e.preventDefault();
            void runAsk(askText);
          }}
        >
          <div className="asst-composer-row">
            <input
              ref={askInputRef}
              data-testid="dock-ask-input"
              className="asst-composer-input"
              value={askText}
              onChange={(e) => setAskText(e.target.value)}
              disabled={offline || askBusy}
              placeholder={
                offline
                  ? "Hive backend offline — reconnect to send commands…"
                  : "Ask Buttersauce to inspect files, run a sandboxed check, or search memory…"
              }
            />
            {askBusy ? (
              <button
                type="button"
                data-testid="dock-ask-stop"
                className="hud-btn"
                style={{ height: 30, padding: "0 12px", display: "inline-flex", alignItems: "center", gap: 6 }}
                onClick={() => void stopActiveTurn()}
              >
                <Square size={12} />
                <span>Stop</span>
              </button>
            ) : (
              <button
                type="submit"
                data-testid="dock-ask-submit"
                className="hud-btn primary"
                style={{ height: 30, padding: "0 12px", display: "inline-flex", alignItems: "center", gap: 6 }}
                disabled={offline || (!askText.trim() && attachedFiles.length === 0 && localFiles.length === 0)}
              >
                <Send size={12} />
                <span>Send</span>
              </button>
            )}
          </div>
          <div className="asst-composer-footer">
            <div className="asst-composer-controls">
              <button
                type="button"
                data-testid="assistant-attach-file-btn"
                className="hud-btn"
                style={{
                  height: 24,
                  padding: "0 8px",
                  fontSize: 11,
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 5,
                  borderColor:
                    attachedFiles.length + localFiles.length > 0 ? "var(--accent-border)" : undefined,
                  color:
                    attachedFiles.length + localFiles.length > 0
                      ? "var(--accent)"
                      : "var(--text-secondary)",
                }}
                disabled={offline}
                onClick={() => setFilePickerOpen((v) => !v)}
              >
                <Paperclip size={11} />
                <span>
                  {attachedFiles.length + localFiles.length > 0
                    ? `@Files (${attachedFiles.length + localFiles.length})`
                    : "@File"}
                </span>
              </button>
              <button
                type="button"
                data-testid="assistant-toggle-screen"
                className="hud-btn"
                style={{
                  height: 24,
                  padding: "0 8px",
                  fontSize: 11,
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 5,
                  borderColor: sessionOn ? "var(--accent-border)" : undefined,
                  color: sessionOn ? "var(--accent)" : "var(--text-secondary)",
                }}
                disabled={offline}
                onClick={() => void toggleScreenSession()}
              >
                <Monitor size={11} />
                <span>{sessionOn ? "Session On" : "Session Off"}</span>
              </button>
              <button
                type="button"
                data-testid="assistant-toggle-camera"
                className="hud-btn"
                style={{
                  height: 24,
                  padding: "0 8px",
                  fontSize: 11,
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 5,
                  borderColor: cameraOn ? "var(--accent-border)" : undefined,
                  color: cameraOn ? "var(--accent)" : "var(--text-secondary)",
                }}
                disabled={offline}
                onClick={() => {
                  void openLocalVision();
                }}
              >
                <Camera size={11} />
                <span>Vision</span>
              </button>
            </div>
            <div style={{ display: "inline-flex", alignItems: "center", gap: 10 }}>
              {!offline && (coreState.mode === "listening" || coreState.mode === "speaking") ? (
                <div className="asst-wave-wrap" aria-label="Audio input level">
                  <canvas ref={waveCanvasRef} style={{ width: 96, height: 18, display: "block" }} />
                </div>
              ) : null}
              <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                Enter to send · Ctrl+K palette
              </span>
            </div>
          </div>
        </form>
        </div>
      </div>
    </div>
  );
}
