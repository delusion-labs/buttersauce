import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  Camera,
  Check,
  Columns2,
  Copy,
  Eye,
  Layers,
  Lock,
  Maximize2,
  Minus,
  Monitor,
  Pause,
  Play,
  Plus,
  Radio,
  RefreshCw,
  Shield,
  ShieldAlert,
  VideoOff,
  X,
} from "lucide-react";
import { PaneShell } from "../components/PaneShell";
import {
  computeObjectContainRect,
  computeStreamStatus,
  createSerialPoller,
  formatBytes,
  formatFrameAge,
  formatHumanLabel,
  formatLatencyMs,
  formatProviderFromModel,
  layoutVisionDetections,
  normalizeDetections,
  resolvePrivacyBadge,
  sanitizeVisionError,
  type DetectionInput,
  type NormalizedDetection,
  type VisionSource,
} from "../vision-math";

interface CameraInfoState {
  ok: boolean;
  live: boolean;
  device: string;
  brio: boolean;
  mode: string;
  width: number;
  height: number;
  format: string;
  fps: number | null;
  fpsActual: number | null;
  latestSeq: number;
  lastFrameAgeMs: number | null;
  bufferedFrames: number;
  motionPct: number;
  motionPeak2s: number;
  motionRegion: string;
  activity: string;
  usb2Limit: boolean;
  modes: Array<{ id: string; available?: boolean }>;
  detections: NormalizedDetection[];
  devices: Array<{ path: string; name: string; capture: boolean }>;
}

interface SessionStatusState {
  on: boolean;
  cloud: boolean;
  camera: boolean;
  focusedWindow: string;
  heartbeatFresh: boolean;
}

interface PrivacyConfigState {
  localOnly: boolean;
  cloudProvider: string;
  cloudKeysConfigured: boolean;
  localVisionModel: string;
  cameraBase: string;
  useSnapshotTransport: boolean;
}

interface VisionAnalysisResult {
  source: VisionSource;
  model: string;
  provider: string;
  privacyMode: "local" | "cloud";
  analysis: string;
  bytes: number | null;
  framesAnalyzed: number | null;
  latencyMs: number;
  timestampMs: number;
}

interface ProbeSummary {
  video0: boolean;
  brioUsb: boolean;
  mjpegStream: boolean;
  device: string;
}

const DEFAULT_PRIVACY: PrivacyConfigState = {
  localOnly: true,
  cloudProvider: "nim",
  cloudKeysConfigured: false,
  localVisionModel: "qwen2.5vl:3b",
  cameraBase: "http://127.0.0.1:8765",
  useSnapshotTransport: false,
};

function formatClock(ms: number | null): string {
  if (!ms) return "—";
  return new Date(ms).toLocaleTimeString([], {
    hour12: false,
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

async function copyTextNative(text: string): Promise<void> {
  try {
    await invoke("hud_clipboard_text", { text });
    return;
  } catch {
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      await navigator.clipboard.writeText(text);
      return;
    }
    throw new Error("Clipboard unavailable");
  }
}

interface WindowEntry {
  id: string;
  title: string;
  class: string;
  width: number;
  height: number;
  focused: boolean;
  sensitive: boolean;
  is_self?: boolean;
  allowed: boolean;
}

interface TimelineItem {
  ts_local: string;
  age_secs: number;
  source: string;
  model: string;
  latency_ms: number;
  motion_pct: number;
  region: string;
  summary: string;
}

interface PendingPresenceAct {
  action: string;
  x?: number | null;
  y?: number | null;
  text: string;
  window_id: string;
  remaining_ms: number;
  expired: boolean;
}

interface ScreenStatsState {
  active_streams: number;
  seq: number;
  bytes_sent: number;
  window_title: string;
  allowlist_enforced: boolean;
}

type VisionViewMode = VisionSource | "split";

export function VisionCamPane() {
  const stageRef = useRef<HTMLDivElement | null>(null);
  const mountedRef = useRef(true);

  const [stageSize, setStageSize] = useState<{ w: number; h: number }>({ w: 800, h: 520 });
  const [naturalSize, setNaturalSize] = useState<{ w: number; h: number }>({ w: 1280, h: 720 });
  const [zoom, setZoom] = useState<number>(1);

  const [source, setSource] = useState<VisionViewMode>("camera");
  const [paused, setPaused] = useState<boolean>(false);
  const [showOverlay, setShowOverlay] = useState<boolean>(true);
  const [selectedDetId, setSelectedDetId] = useState<string | null>(null);

  const [privacyConfig, setPrivacyConfig] = useState<PrivacyConfigState>(DEFAULT_PRIVACY);
  const [sessionStatus, setSessionStatus] = useState<SessionStatusState>({
    on: false,
    cloud: false,
    camera: false,
    focusedWindow: "",
    heartbeatFresh: false,
  });

  const [camInfo, setCamInfo] = useState<CameraInfoState | null>(null);
  const [probe, setProbe] = useState<ProbeSummary | null>(null);
  const [frameSrc, setFrameSrc] = useState<string>("");
  const [camTransport, setCamTransport] = useState<"mjpeg" | "fallback_snapshot">("mjpeg");
  const [screenStreamUrl, setScreenStreamUrl] = useState<string>("");
  const [screenStreamErr, setScreenStreamErr] = useState<string | null>(null);
  const [screenStats, setScreenStats] = useState<ScreenStatsState>({
    active_streams: 0,
    seq: 0,
    bytes_sent: 0,
    window_title: "",
    allowlist_enforced: false,
  });

  // Window allowlist, Watch Mode timeline, and Presence-Token approvals
  const [openWindows, setOpenWindows] = useState<WindowEntry[]>([]);
  const [pinnedWindowId, setPinnedWindowId] = useState<number | null>(null);
  const [allowlistEnforced, setAllowlistEnforced] = useState<boolean>(false);
  const [watchEnabled, setWatchEnabled] = useState<boolean>(false);
  const [watchPausedByStandby, setWatchPausedByStandby] = useState<boolean>(false);
  const [watchAutonomyMode, setWatchAutonomyMode] = useState<string>("ask_first");
  const [timelineEntries, setTimelineEntries] = useState<TimelineItem[]>([]);
  const [pendingPresence, setPendingPresence] = useState<PendingPresenceAct | null>(null);
  const [presenceBusy, setPresenceBusy] = useState<boolean>(false);
  const [presenceMsg, setPresenceMsg] = useState<string | null>(null);
  const [camOffline, setCamOffline] = useState<boolean>(false);
  const [camErr, setCamErr] = useState<string | null>(null);
  const [loading, setLoading] = useState<boolean>(true);
  const [refreshing, setRefreshing] = useState<boolean>(false);
  const [lastUpdatedMs, setLastUpdatedMs] = useState<number | null>(null);

  const [analyzing, setAnalyzing] = useState<boolean>(false);
  const [analyzeElapsedMs, setAnalyzeElapsedMs] = useState<number>(0);
  const [analysisResult, setAnalysisResult] = useState<VisionAnalysisResult | null>(null);
  const [analyzeErr, setAnalyzeErr] = useState<string | null>(null);
  const [modeErr, setModeErr] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      // Clean teardown of MJPEG streams on unmount so WebKitGTK closes multipart connections immediately
      setFrameSrc("");
      setScreenStreamUrl("");
      void invoke("hive_vision_screen_stop").catch(() => null);
    };
  }, []);

  // Track stage container size for exact object-contain alignment
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const measure = () => {
      const r = el.getBoundingClientRect();
      if (r.width > 10 && r.height > 10) {
        setStageSize({ w: Math.round(r.width), h: Math.round(r.height) });
      }
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [source, camOffline]);

  // Esc dismisses selected detection without closing the VisionCam window
  useEffect(() => {
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape" && selectedDetId !== null) {
        ev.preventDefault();
        ev.stopImmediatePropagation();
        setSelectedDetId(null);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [selectedDetId]);

  // Live elapsed counter while Vision Analyze is running
  useEffect(() => {
    if (!analyzing) {
      setAnalyzeElapsedMs(0);
      return;
    }
    const start = Date.now();
    const id = setInterval(() => setAnalyzeElapsedMs(Date.now() - start), 100);
    return () => clearInterval(id);
  }, [analyzing]);

  const loadPrivacyConfig = useCallback(async (): Promise<PrivacyConfigState> => {
    try {
      const cfg = await invoke<any>("vision_privacy_config");
      if (cfg && typeof cfg === "object") {
        const next: PrivacyConfigState = {
          localOnly: Boolean(cfg.local_only),
          cloudProvider: String(cfg.cloud_provider || "nim"),
          cloudKeysConfigured: Boolean(cfg.cloud_keys_configured),
          localVisionModel: String(cfg.local_vision_model || "qwen2.5vl:3b"),
          cameraBase: String(cfg.camera_base || "http://127.0.0.1:8765"),
          useSnapshotTransport: Boolean(cfg.use_snapshot_transport),
        };
        if (mountedRef.current) setPrivacyConfig(next);
        return next;
      }
    } catch {
      // Fail closed to local-only defaults
    }
    return DEFAULT_PRIVACY;
  }, []);

  const loadSessionStatus = useCallback(async () => {
    try {
      const res = await invoke<any>("buttersauce_control", {
        action: "session_status",
        args: {},
      });
      if (mountedRef.current && res && typeof res === "object") {
        setSessionStatus({
          on: Boolean(res.on),
          cloud: Boolean(res.cloud),
          camera: Boolean(res.camera),
          focusedWindow: typeof res.focused_window === "string" ? res.focused_window.trim() : "",
          heartbeatFresh: Boolean(res.heartbeat_fresh),
        });
      }
    } catch {
      // Keep last known fail-closed session status
    }
  }, []);

  const fetchCameraFrame = useCallback(
    async (cfg: PrivacyConfigState, forceFallback = false) => {
      if (forceFallback || cfg.useSnapshotTransport) {
        const snap = await invoke<any>("camera_frame_snapshot");
        if (mountedRef.current && snap?.ok && typeof snap.data_url === "string") {
          setCamTransport("fallback_snapshot");
          setFrameSrc(snap.data_url);
        }
        return;
      }
      try {
        const url = await invoke<string>("camera_stream_url");
        if (mountedRef.current && url) {
          setCamTransport("mjpeg");
          const sep = url.includes("?") ? "&" : "?";
          setFrameSrc(`${url}${sep}t=${Date.now()}`);
        }
      } catch {
        const snap = await invoke<any>("camera_frame_snapshot");
        if (mountedRef.current && snap?.ok && typeof snap.data_url === "string") {
          setCamTransport("fallback_snapshot");
          setFrameSrc(snap.data_url);
        }
      }
    },
    []
  );

  const connectScreenStream = useCallback(async () => {
    setScreenStreamErr(null);
    try {
      const res = await invoke<{ ok?: boolean; url?: string }>("hive_vision_screen_stream_url", {
        fps: 4,
        windowId: pinnedWindowId,
      });
      if (mountedRef.current && res?.url) {
        setScreenStreamUrl(`${res.url}&t=${Date.now()}`);
      }
    } catch (e) {
      if (mountedRef.current) {
        setScreenStreamUrl("");
        setScreenStreamErr(sanitizeVisionError(String(e)));
      }
    }
  }, [pinnedWindowId]);

  const loadVisionControlState = useCallback(async () => {
    const [statsRes, winsRes, tlRes, presRes] = await Promise.all([
      invoke<any>("hive_vision_screen_stats").catch(() => null),
      invoke<any>("hive_vision_windows_list").catch(() => null),
      invoke<any>("hive_vision_timeline_get").catch(() => null),
      invoke<any>("hive_vision_presence_pending").catch(() => null),
    ]);
    if (!mountedRef.current) return;
    if (statsRes && statsRes.ok) {
      setScreenStats({
        active_streams: Number(statsRes.active_streams || 0),
        seq: Number(statsRes.seq || 0),
        bytes_sent: Number(statsRes.bytes_sent || 0),
        window_title: String(statsRes.window_title || ""),
        allowlist_enforced: Boolean(statsRes.allowlist_enforced),
      });
    }
    if (winsRes && winsRes.ok) {
      setAllowlistEnforced(Boolean(winsRes.allowlist_enforced));
      setOpenWindows(Array.isArray(winsRes.windows) ? (winsRes.windows as WindowEntry[]) : []);
    }
    if (tlRes && tlRes.ok) {
      setWatchEnabled(Boolean(tlRes.watch_enabled));
      setWatchPausedByStandby(Boolean(tlRes.paused_by_standby));
      setWatchAutonomyMode(String(tlRes.autonomy_mode || "ask_first"));
      setTimelineEntries(Array.isArray(tlRes.entries) ? (tlRes.entries as TimelineItem[]) : []);
    }
    if (presRes && presRes.ok) {
      const p = presRes.pending;
      setPendingPresence(p && typeof p === "object" ? (p as PendingPresenceAct) : null);
    }
  }, []);

  const handleToggleWindowAllow = async (winId: string, allow: boolean) => {
    try {
      await invoke("hive_vision_windows_allow", {
        payload: { window_id: winId, allow },
      });
      await loadVisionControlState();
    } catch (e) {
      setScreenStreamErr(sanitizeVisionError(String(e)));
    }
  };

  const handleToggleAllowlistEnforced = async (enforce: boolean) => {
    try {
      await invoke("hive_vision_windows_allow", {
        payload: { enforce },
      });
      setAllowlistEnforced(enforce);
      await loadVisionControlState();
    } catch (e) {
      setScreenStreamErr(sanitizeVisionError(String(e)));
    }
  };

  const handleToggleWatchMode = async (enabled: boolean) => {
    try {
      const res = await invoke<any>("hive_vision_watch_set", { enabled });
      setWatchEnabled(Boolean(res?.watch_enabled));
      setWatchPausedByStandby(Boolean(res?.paused_by_standby));
      await loadVisionControlState();
    } catch (e) {
      setAnalyzeErr(sanitizeVisionError(String(e)));
    }
  };

  const handlePresenceDecision = async (decision: "approve" | "deny") => {
    setPresenceBusy(true);
    setPresenceMsg(null);
    try {
      const res = await invoke<any>("hive_vision_presence_respond", { decision });
      if (res?.ok) {
        setPresenceMsg(
          decision === "approve"
            ? `Action approved: ${String(res.result || "executed")}`
            : "Desktop action denied and cleared."
        );
      } else {
        setPresenceMsg(String(res?.error || "Presence decision rejected."));
      }
      await loadVisionControlState();
    } catch (e) {
      setPresenceMsg(sanitizeVisionError(String(e)));
    } finally {
      setPresenceBusy(false);
    }
  };

  // Manage live Screen MJPEG stream lifecycle (connect when screen/split & unpaused, cleanly abort otherwise)
  useEffect(() => {
    const wantsScreen = !paused && (source === "screen" || source === "split");
    if (wantsScreen) {
      void connectScreenStream();
    } else {
      setScreenStreamUrl("");
      void invoke("hive_vision_screen_stop").catch(() => null);
    }
  }, [source, paused, connectScreenStream]);

  // Cleanly close Camera MJPEG connection when paused or switched to Screen-only
  useEffect(() => {
    const wantsCam = !paused && (source === "camera" || source === "split");
    if (!wantsCam) {
      setFrameSrc("");
    } else if (!camOffline) {
      void fetchCameraFrame(privacyConfig);
    }
  }, [source, paused, camOffline, fetchCameraFrame, privacyConfig]);

  const refreshTelemetry = useCallback(
    async (opts?: { forceFrame?: boolean; overrideConfig?: PrivacyConfigState }) => {
      setRefreshing(true);
      const cfg = opts?.overrideConfig ?? privacyConfig;

      await Promise.all([loadSessionStatus(), loadVisionControlState()]);

      try {
        const info = await invoke<any>("camera_info");
        if (!mountedRef.current) return;
        const w = Number(info?.width) > 0 ? Number(info.width) : 1280;
        const h = Number(info?.height) > 0 ? Number(info.height) : 720;
        const parsedInfo: CameraInfoState = {
          ok: info?.ok !== false,
          live: Boolean(info?.live),
          device: typeof info?.device === "string" ? info.device : "",
          devices: Array.isArray(info?.devices)
            ? info.devices
                .filter((d: { path?: unknown }) => typeof d?.path === "string")
                .map((d: { path: string; name?: unknown; capture?: unknown }) => ({
                  path: d.path,
                  name: typeof d.name === "string" ? d.name : d.path,
                  capture: d.capture !== false,
                }))
            : [],
          brio: Boolean(info?.brio),
          mode: typeof info?.mode === "string" ? info.mode : "",
          width: w,
          height: h,
          format: typeof info?.format === "string" ? info.format : "MJPG",
          fps: typeof info?.fps === "number" && Number.isFinite(info.fps) ? info.fps : null,
          fpsActual:
            typeof info?.fps_actual === "number" && Number.isFinite(info.fps_actual)
              ? info.fps_actual
              : null,
          latestSeq: Number(info?.latest_seq || 0),
          lastFrameAgeMs:
            typeof info?.last_frame_age_ms === "number" && Number.isFinite(info.last_frame_age_ms)
              ? info.last_frame_age_ms
              : null,
          bufferedFrames: Number(info?.buffered_frames || 0),
          motionPct:
            typeof info?.motion_pct === "number" && Number.isFinite(info.motion_pct)
              ? info.motion_pct
              : 0,
          motionPeak2s:
            typeof info?.motion_peak_2s === "number" && Number.isFinite(info.motion_peak_2s)
              ? info.motion_peak_2s
              : 0,
          motionRegion: typeof info?.motion_region === "string" ? info.motion_region : "",
          activity: typeof info?.activity === "string" ? info.activity : "still",
          usb2Limit: Boolean(info?.usb2_limit),
          modes: Array.isArray(info?.modes) ? info.modes : [],
          detections: normalizeDetections(info?.detections as DetectionInput[]),
        };
        try {
          const faces = await invoke<any>("hive_pane_action", {
            action: "face_scan",
            args: {},
          });
          if (faces?.ok === false && typeof faces?.error === "string") {
            setCamErr(`Face gallery: ${sanitizeVisionError(faces.error)}`);
          } else if (Array.isArray(faces?.detections) && faces.detections.length > 0) {
            parsedInfo.detections = normalizeDetections(faces.detections as DetectionInput[]);
          }
        } catch (faceErr) {
          setCamErr(`Face gallery: ${sanitizeVisionError(String(faceErr))}`);
        }
        setCamInfo(parsedInfo);
        setNaturalSize((prev) => (prev.w === w && prev.h === h ? prev : { w, h }));
        setCamOffline(false);
        setCamErr(null);
        if (opts?.forceFrame) {
          setAnalyzeErr(null);
          setModeErr(null);
        }

        if (!paused && (opts?.forceFrame || cfg.useSnapshotTransport || !frameSrc)) {
          try {
            await fetchCameraFrame(cfg);
          } catch (frameErr) {
            if (mountedRef.current) {
              setCamErr(sanitizeVisionError(String(frameErr)));
            }
          }
        }
      } catch (err) {
        if (!mountedRef.current) return;
        setCamOffline(true);
        setCamErr(sanitizeVisionError(String(err)));
        setCamInfo(null);
        setFrameSrc("");
        try {
          const p = await invoke<any>("camera_probe");
          if (mountedRef.current && p && typeof p === "object") {
            setProbe({
              video0: Boolean(p.video0),
              brioUsb: Boolean(p.brio_usb),
              mjpegStream: Boolean(p.mjpeg_stream),
              device: typeof p.device === "string" ? p.device : "",
            });
          }
        } catch {
          if (mountedRef.current) setProbe(null);
        }
      } finally {
        if (mountedRef.current) {
          setLastUpdatedMs(Date.now());
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [fetchCameraFrame, frameSrc, loadSessionStatus, paused, privacyConfig]
  );

  // Initial hydrate + hud-update listener
  useEffect(() => {
    void loadPrivacyConfig().then((cfg) => refreshTelemetry({ forceFrame: true, overrideConfig: cfg }));

    const unlisten = listen("hud-update", (ev) => {
      const raw = ev.payload as any;
      const p = raw?.payload || raw || {};
      if (p.close === true || p.live === false) {
        setPaused(true);
        return;
      }
      if (Array.isArray(p.detections)) {
        const norm = normalizeDetections(p.detections as DetectionInput[]);
        setCamInfo((prev) => (prev ? { ...prev, detections: norm } : prev));
      }
      if (typeof p.analysis === "string" && p.analysis.trim()) {
        setAnalysisResult({
          source: p.source === "screen" ? "screen" : "camera",
          model: String(p.model || "—"),
          provider: formatProviderFromModel(p.model, "—"),
          privacyMode: "local",
          analysis: p.analysis.trim(),
          bytes: typeof p.bytes === "number" ? p.bytes : null,
          framesAnalyzed: typeof p.frames_analyzed === "number" ? p.frames_analyzed : null,
          latencyMs: typeof p.latency_ms === "number" ? p.latency_ms : 0,
          timestampMs: Date.now(),
        });
      }
    });

    return () => {
      void unlisten.then((fn) => fn());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Periodic live telemetry & snapshot refresh while running (non-overlapping in-flight guard)
  useEffect(() => {
    if (paused) return;
    const poller = createSerialPoller(
      async () => {
        await refreshTelemetry({
          forceFrame: source === "camera" && privacyConfig.useSnapshotTransport,
        });
      },
      2500,
      () => document.hidden
    );
    poller.start();
    return () => poller.stop();
  }, [paused, source, privacyConfig.useSnapshotTransport, refreshTelemetry]);

  const detections = useMemo(() => camInfo?.detections ?? [], [camInfo]);

  // Clear stale selection if detection disappears
  useEffect(() => {
    if (selectedDetId && !detections.some((d) => d.id === selectedDetId)) {
      setSelectedDetId(null);
    }
  }, [detections, selectedDetId]);

  const selectedDet = useMemo(
    () => detections.find((d) => d.id === selectedDetId) ?? null,
    [detections, selectedDetId]
  );

  const privacySource: VisionSource = source === "screen" ? "screen" : "camera";

  const privacyBadge = useMemo(
    () =>
      resolvePrivacyBadge({
        source: privacySource,
        localOnly: privacyConfig.localOnly,
        sessionOn: sessionStatus.on,
        cloudOn: sessionStatus.cloud,
        cloudProvider: privacyConfig.cloudProvider,
        cloudKeysConfigured: privacyConfig.cloudKeysConfigured,
      }),
    [privacyConfig, sessionStatus.cloud, sessionStatus.on, privacySource]
  );

  const partialErrorText = useMemo(() => {
    if (source === "camera" && camOffline) return "";
    const msgs: string[] = [];
    if (modeErr) msgs.push(`Mode switch failed: ${modeErr}`);
    if (camInfo?.usb2Limit) msgs.push("USB 2.0 bandwidth limit — 4K unavailable on current port.");
    return msgs.join(" · ");
  }, [camInfo?.usb2Limit, camOffline, modeErr, source]);

  const streamStatus = useMemo(() => {
    if ((source === "screen" || source === "split") && !paused && Boolean(screenStreamUrl)) {
      return {
        paneStatus: "live" as const,
        badge: "Live",
        stale: false,
      };
    }
    return computeStreamStatus({
      source: privacySource,
      paused,
      cameraOffline: source === "camera" && camOffline,
      cameraLive: Boolean(camInfo?.live),
      latestSeq: camInfo?.latestSeq ?? 0,
      lastFrameAgeMs: camInfo?.lastFrameAgeMs ?? null,
      hasPartialError: Boolean(analyzeErr || modeErr),
      sessionOn: sessionStatus.on,
      usb2Limit: Boolean(camInfo?.usb2Limit),
    });
  }, [analyzeErr, camInfo, camOffline, modeErr, paused, privacySource, screenStreamUrl, sessionStatus.on, source]);

  const frameRect = useMemo(
    () => computeObjectContainRect(stageSize.w, stageSize.h, naturalSize.w, naturalSize.h, zoom),
    [naturalSize.h, naturalSize.w, stageSize.h, stageSize.w, zoom]
  );

  const overlayLayout = useMemo(
    () =>
      layoutVisionDetections(
        source === "camera" && !camOffline ? detections : [],
        frameRect,
        selectedDetId,
        showOverlay
      ),
    [camOffline, detections, frameRect, selectedDetId, showOverlay, source]
  );

  const handleAnalyze = async () => {
    if (analyzing) return;
    setAnalyzing(true);
    setAnalyzeErr(null);
    const startMs = Date.now();
    try {
      // Strictly adheres to Rust parse_vision_source ("camera" | "screen")
      const res = await invoke<any>("hive_pane_action", {
        action: "vision_analyze",
        args: {
          source,
          prompt:
            source === "camera"
              ? "Describe concisely what is visible in the live camera frame."
              : "Describe concisely what is visible in the active desktop screen.",
        },
      });
      const elapsed = Math.max(1, Date.now() - startMs);
      if (res?.ok && typeof res.analysis === "string" && res.analysis.trim()) {
        if (Array.isArray(res.faces) && res.faces.length > 0) {
          setCamInfo((prev) =>
            prev
              ? { ...prev, detections: normalizeDetections(res.faces as DetectionInput[]) }
              : prev
          );
        }
        const modelStr = String(res.model || privacyConfig.localVisionModel);
        const providerStr = formatProviderFromModel(
          modelStr,
          privacyBadge.mode === "cloud" ? formatHumanLabel(privacyConfig.cloudProvider) : "Local Ollama"
        );
        const usedCloud = providerStr !== "Local Ollama" && providerStr !== "—";
        setAnalysisResult({
          source: privacySource,
          model: modelStr,
          provider: providerStr,
          privacyMode: usedCloud ? "cloud" : "local",
          analysis: res.analysis.trim(),
          bytes: typeof res.bytes === "number" ? res.bytes : null,
          framesAnalyzed: typeof res.frames_analyzed === "number" ? res.frames_analyzed : null,
          latencyMs: elapsed,
          timestampMs: Date.now(),
        });
      } else {
        setAnalysisResult(null);
        setAnalyzeErr(sanitizeVisionError(String(res?.error || "Vision inference returned no output")));
      }
    } catch (err) {
      setAnalysisResult(null);
      setAnalyzeErr(sanitizeVisionError(String(err)));
    } finally {
      if (mountedRef.current) setAnalyzing(false);
    }
  };

  const handleModeSwitch = async (modeId: string) => {
    setModeErr(null);
    try {
      await invoke("buttersauce_control", { action: "camera_mode", args: { mode: modeId } });
      setPaused(false);
      await refreshTelemetry({ forceFrame: true });
    } catch (err) {
      setModeErr(sanitizeVisionError(String(err)));
    }
  };

  const handleCopy = async (key: string, text: string) => {
    try {
      await copyTextNative(text);
      setCopiedKey(key);
      setTimeout(() => setCopiedKey((cur) => (cur === key ? null : cur)), 2000);
    } catch {
      // ignore
    }
  };

  const isCameraOfflineView = source === "camera" && camOffline;
  const hasLiveFrame = source === "camera" && !camOffline && Boolean(frameSrc);
  const canAnalyze = !analyzing && (source === "screen" || !camOffline);

  const paneSubtitle = isCameraOfflineView
    ? sessionStatus.on
      ? "Camera service unreachable"
      : "Camera paused — Session Off"
    : `Updated ${formatClock(lastUpdatedMs)}`;

  return (
    <PaneShell
      title="BUTTERSAUCE · VISION"
      subtitle={paneSubtitle}
      status={streamStatus.paneStatus}
      statusLabel={streamStatus.badge}
      headerActions={
        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
          <span
            data-testid="vis-privacy-badge"
            className={`vis-privacy-pill${privacyBadge.tone === "warn" ? " warn" : ""}`}
            title={privacyBadge.detail}
          >
            {privacyBadge.tone === "warn" ? <ShieldAlert size={12} /> : <Shield size={12} />}
            {privacyBadge.badge}
          </span>
          <div className="geo-segmented" role="tablist" aria-label="Vision Source">
            <button
              type="button"
              role="tab"
              aria-selected={source === "camera"}
              data-testid="vis-source-camera"
              className={`geo-seg-btn${source === "camera" ? " active" : ""}`}
              onClick={() => {
                if (source !== "camera") {
                  setSource("camera");
                  setAnalysisResult(null);
                  setAnalyzeErr(null);
                }
              }}
            >
              <Camera size={12} /> Camera
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={source === "screen"}
              data-testid="vis-source-screen"
              className={`geo-seg-btn${source === "screen" ? " active" : ""}`}
              onClick={() => {
                if (source !== "screen") {
                  setSource("screen");
                  setAnalysisResult(null);
                  setAnalyzeErr(null);
                }
              }}
            >
              <Monitor size={12} /> Screen
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={source === "split"}
              data-testid="vis-source-split"
              className={`geo-seg-btn${source === "split" ? " active" : ""}`}
              onClick={() => {
                if (source !== "split") {
                  setSource("split");
                  setAnalysisResult(null);
                  setAnalyzeErr(null);
                }
              }}
            >
              <Columns2 size={12} /> Split Live
            </button>
          </div>
          <button
            type="button"
            data-testid="vis-refresh"
            className="geo-ui-btn"
            onClick={() => void refreshTelemetry({ forceFrame: true })}
            disabled={refreshing}
            title="Refresh camera telemetry, session firewall state, and frame"
          >
            <RefreshCw size={12} className={refreshing ? "spin" : ""} />
            {refreshing ? "Syncing…" : "Refresh"}
          </button>
        </div>
      }
    >
      <div className="vis-workbench" data-testid="vis-workbench">
        {/* Single-row slim telemetry KPI strip */}
        <section className="vis-metrics-bar" aria-label="Vision Telemetry">
          <div className="geo-metric-tile">
            <div className="geo-metric-top">
              <span className="geo-metric-label">Resolution</span>
            </div>
            <div
              className={`geo-metric-val${isCameraOfflineView || source === "screen" ? " muted" : ""}`}
              data-testid="vis-metric-resolution"
            >
              {isCameraOfflineView
                ? "—"
                : source === "screen"
                  ? "Desktop"
                  : camInfo
                    ? `${camInfo.width} × ${camInfo.height}`
                    : "—"}
            </div>
            <div className="geo-metric-sub" data-testid="vis-metric-format">
              {isCameraOfflineView
                ? "—"
                : source === "screen"
                  ? sessionStatus.on
                    ? "Session active"
                    : "Session off"
                  : camInfo
                    ? `${formatHumanLabel(camInfo.format)} · ${formatHumanLabel(camInfo.mode)}`
                    : "—"}
            </div>
          </div>

          <div className="geo-metric-tile">
            <div className="geo-metric-top">
              <span className="geo-metric-label">Frame Rate</span>
            </div>
            <div
              className={`geo-metric-val${isCameraOfflineView || source === "screen" || paused ? " muted" : ""}`}
              data-testid="vis-metric-fps"
            >
              {isCameraOfflineView || source === "screen" || paused
                ? "—"
                : camInfo && camInfo.fpsActual !== null
                  ? `${camInfo.fpsActual.toFixed(1)} fps`
                  : "—"}
            </div>
            <div className="geo-metric-sub">
              {isCameraOfflineView || source === "screen"
                ? "—"
                : paused
                  ? "Stream paused"
                  : camInfo && camInfo.fps !== null
                    ? `Target ${camInfo.fps} fps`
                    : "—"}
            </div>
          </div>

          <div className="geo-metric-tile">
            <div className="geo-metric-top">
              <span className="geo-metric-label">Frame Age</span>
            </div>
            <div
              className={`geo-metric-val${isCameraOfflineView || source === "screen"
                ? " muted"
                : streamStatus.stale
                  ? " warn"
                  : ""
                }`}
              data-testid="vis-metric-age"
            >
              {isCameraOfflineView || source === "screen"
                ? "—"
                : formatFrameAge(camInfo?.lastFrameAgeMs)}
            </div>
            <div className="geo-metric-sub" data-testid="vis-metric-seq">
              {isCameraOfflineView || source === "screen"
                ? "—"
                : streamStatus.stale
                  ? (
                    <span data-testid="vis-stale-badge">
                      {camInfo && camInfo.latestSeq > 0
                        ? `Delayed · Seq #${camInfo.latestSeq}`
                        : "Frame delayed"}
                    </span>
                  )
                  : camInfo && camInfo.latestSeq > 0
                    ? `Seq #${camInfo.latestSeq}`
                    : "No frames yet"}
            </div>
          </div>

          <div className="geo-metric-tile">
            <div className="geo-metric-top">
              <span className="geo-metric-label">Detections</span>
            </div>
            <div
              className={`geo-metric-val${isCameraOfflineView || source === "screen" ? " muted" : ""}`}
              data-testid="vis-metric-detections"
            >
              {isCameraOfflineView || source === "screen"
                ? "—"
                : `${detections.length} ${detections.length === 1 ? "detection" : "detections"}`}
            </div>
            <div className="geo-metric-sub" data-testid="vis-metric-motion">
              {isCameraOfflineView || source === "screen"
                ? "—"
                : camInfo
                  ? `Motion ${camInfo.motionPct.toFixed(1)}% · ${formatHumanLabel(camInfo.motionRegion || camInfo.activity)}`
                  : "—"}
            </div>
          </div>

          <div className="geo-metric-tile">
            <div className="geo-metric-top">
              <span className="geo-metric-label">Privacy Firewall</span>
            </div>
            <div
              className={`geo-metric-val${privacyBadge.tone === "warn" ? " warn" : ""}`}
              data-testid="vis-metric-privacy"
            >
              {privacyBadge.shortBadge}
            </div>
            <div className="geo-metric-sub" data-testid="vis-metric-privacy-detail">
              {privacyBadge.detail}
            </div>
          </div>
        </section>

        {/* Single-row instrument control toolbar */}
        <section className="vis-toolbar" aria-label="Vision Controls">
          <div className="vis-toolbar-left">
            <button
              type="button"
              data-testid="vis-toggle-pause"
              className={`geo-ui-btn${!paused && !(source === "camera" && camOffline) ? " active" : ""}`}
              disabled={source === "camera" && camOffline}
              onClick={() => {
                const next = !paused;
                setPaused(next);
                if (!next) void refreshTelemetry({ forceFrame: true });
              }}
            >
              {paused ? <Play size={12} /> : <Pause size={12} />}
              {paused ? "Resume" : "Pause"}
            </button>

            <button
              type="button"
              data-testid="vis-toggle-overlay"
              className={`geo-ui-btn${showOverlay && hasLiveFrame ? " active" : ""}`}
              disabled={!hasLiveFrame}
              onClick={() => setShowOverlay((v) => !v)}
              title="Toggle calibrated detection bounding-box overlay"
            >
              <Layers size={12} /> Overlay
            </button>

            <div className="vis-zoom-group" role="group" aria-label="Viewport Zoom">
              <button
                type="button"
                data-testid="vis-zoom-out"
                className="vis-zoom-btn"
                disabled={!hasLiveFrame || zoom <= 1}
                onClick={() => setZoom((z) => Math.max(1, Number((z - 0.25).toFixed(2))))}
                aria-label="Zoom out"
                title="Zoom out"
              >
                <Minus size={12} />
              </button>
              <span
                className={`vis-zoom-val${!hasLiveFrame ? " muted" : ""}`}
                data-testid="vis-zoom-readout"
              >
                {hasLiveFrame ? `${Math.round(zoom * 100)}%` : "—"}
              </span>
              <button
                type="button"
                data-testid="vis-zoom-in"
                className="vis-zoom-btn"
                disabled={!hasLiveFrame || zoom >= 2}
                onClick={() => setZoom((z) => Math.min(2, Number((z + 0.25).toFixed(2))))}
                aria-label="Zoom in"
                title="Zoom in"
              >
                <Plus size={12} />
              </button>
            </div>
            <button
              type="button"
              data-testid="vis-zoom-fit"
              className="geo-ui-btn"
              disabled={!hasLiveFrame || zoom === 1}
              onClick={() => setZoom(1)}
              title="Reset viewport fit to 100%"
            >
              <Maximize2 size={12} /> Fit
            </button>

            {source === "camera" && !camOffline && camInfo && camInfo.modes.length > 0 && (
              <div className="vis-mode-group" role="group" aria-label="Resolution Modes">
                {camInfo.modes.map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    data-testid={`vis-mode-${m.id}`}
                    className={`geo-seg-btn${camInfo.mode === m.id ? " active" : ""}`}
                    disabled={m.available === false}
                    onClick={() => void handleModeSwitch(m.id)}
                    title={
                      m.available === false
                        ? `${formatHumanLabel(m.id)} unavailable on current link`
                        : `Switch camera to ${formatHumanLabel(m.id)}`
                    }
                  >
                    {formatHumanLabel(m.id)}
                  </button>
                ))}
              </div>
            )}
          </div>

          <div className="vis-toolbar-right">
            <button
              type="button"
              data-testid="vis-analyze"
              className="geo-ui-btn primary"
              disabled={!canAnalyze}
              onClick={() => void handleAnalyze()}
            >
              <Eye size={12} />
              {analyzing
                ? `Analyzing (${formatLatencyMs(analyzeElapsedMs)})…`
                : source === "camera"
                  ? "Analyze Frame"
                  : "Analyze Screen"}
            </button>
          </div>
        </section>

        {/* Partial error banner (suppressed completely in full camera-offline mode) */}
        {partialErrorText && (
          <div className="geo-partial-banner" data-testid="vis-partial-banner" role="status">
            <span className="geo-partial-text">
              <AlertTriangle size={13} style={{ flexShrink: 0 }} />
              <span>{partialErrorText}</span>
            </span>
            {analyzeErr && (
              <button
                type="button"
                data-testid="vis-partial-retry"
                className="geo-ui-btn"
                onClick={() => void handleAnalyze()}
              >
                Retry
              </button>
            )}
          </div>
        )}

        {/* Main Workspace: Framed Viewport + Framed Inspector */}
        <div className={`vis-workspace${isCameraOfflineView ? " offline-single" : ""}`}>
          <section className="vis-viewport-panel" aria-label="Optical Viewport">
            {!isCameraOfflineView && (
              <div className="vis-stage-header" data-testid="vis-stage-header">
                <span className="vis-stage-title">
                  {source === "split" ? (
                    <Columns2 size={12} />
                  ) : source === "camera" ? (
                    <Camera size={12} />
                  ) : (
                    <Monitor size={12} />
                  )}
                  {source === "split"
                    ? "Split Live · Camera + Screen"
                    : source === "camera"
                      ? `Camera · ${camInfo?.device || "auto"}${camInfo?.brio ? " (Brio)" : ""}`
                      : `Screen · ${screenStats.window_title || sessionStatus.focusedWindow || "Active Desktop"}`}
                </span>
                <span className="vis-stage-meta">
                  {source === "camera" && camInfo ? (
                    <>
                      {camInfo.devices.filter((d) => d.capture).length > 0 ? (
                        <select
                          aria-label="Camera capture device"
                          data-testid="vis-camera-device-select"
                          value={camInfo.device}
                          onChange={(e) => {
                            const device = e.target.value;
                            void invoke("hive_pane_action", {
                              action: "camera_select",
                              args: { device },
                            })
                              .then(() => refreshTelemetry({ forceFrame: true }))
                              .catch((err) => setCamErr(sanitizeVisionError(String(err))));
                          }}
                        >
                          {camInfo.devices
                            .filter((d) => d.capture)
                            .map((d) => (
                              <option key={d.path} value={d.path}>
                                {d.name ? `${d.name} (${d.path})` : d.path}
                              </option>
                            ))}
                        </select>
                      ) : null}
                      <span>{`${naturalSize.w}×${naturalSize.h}`}</span>
                      <span>·</span>
                      <span>
                        {showOverlay
                          ? `Overlay ON (${detections.length})`
                          : "Overlay OFF"}
                      </span>
                    </>
                  ) : source === "split" ? (
                    <span>
                      {`Cam ${camInfo?.fpsActual ? `${camInfo.fpsActual.toFixed(1)}fps` : "—"} · Screen Seq #${screenStats.seq}`}
                    </span>
                  ) : (
                    <>
                      <select
                        aria-label="Screen capture target window"
                        data-testid="vis-screen-target-select-single"
                        value={pinnedWindowId === null ? "" : String(pinnedWindowId)}
                        onChange={(e) => {
                          const val = e.target.value;
                          setPinnedWindowId(val ? Number(val) : null);
                        }}
                        style={{
                          background: "var(--bg-surface)",
                          color: "var(--text-primary)",
                          border: "1px solid var(--border-subtle)",
                          borderRadius: 4,
                          fontSize: 11,
                          padding: "2px 6px",
                          maxWidth: 220,
                        }}
                      >
                        <option value="">Auto (Working Window)</option>
                        {openWindows
                          .filter((w) => !w.is_self && !w.sensitive)
                          .map((w) => (
                            <option key={w.id} value={w.id}>
                              {w.title}
                            </option>
                          ))}
                      </select>
                      <span>
                        {screenStreamUrl && !paused
                          ? `Live MJPEG · Seq #${screenStats.seq}`
                          : paused
                            ? "Stream Paused"
                            : "Connecting…"}
                      </span>
                    </>
                  )}
                </span>
              </div>
            )}

            <div className="vis-stage" ref={stageRef} data-testid="vis-stage">
              {isCameraOfflineView ? (
                <div className="vis-offline-card" data-testid="vis-state-offline">
                  {!sessionStatus.on ? (
                    <>
                      <Pause size={26} color="#f59e0b" />
                      <div className="mem-empty-title" data-testid="vis-session-paused-title">
                        Camera Paused — Session Off
                      </div>
                      <div className="mem-empty-desc">
                        Privacy session is currently off, so local camera capture is paused by the
                        privacy session guard. Enable Session to resume camera capture, or switch to
                        Screen source.
                      </div>
                      <div style={{ display: "flex", gap: 8 }}>
                        <button
                          type="button"
                          data-testid="vis-enable-session-btn"
                          className="geo-ui-btn primary"
                          onClick={async () => {
                            try {
                              await invoke("buttersauce_control", {
                                action: "session",
                                args: { on: true },
                              });
                              setTimeout(() => void refreshTelemetry({ forceFrame: true }), 400);
                            } catch (e) {
                              setCamErr(e instanceof Error ? e.message : String(e));
                            }
                          }}
                        >
                          <Play size={12} /> Enable Session
                        </button>
                        <button
                          type="button"
                          data-testid="vis-offline-retry"
                          className="geo-ui-btn"
                          onClick={() => void refreshTelemetry({ forceFrame: true })}
                        >
                          <RefreshCw size={12} /> Retry Connection
                        </button>
                      </div>
                    </>
                  ) : (
                    <>
                      <VideoOff size={26} color="#ef4444" />
                      <div className="mem-empty-title">Camera Stream Offline</div>
                      <div className="mem-empty-desc">
                        {probe?.brioUsb || probe?.video0 ? (
                          <>
                            {`Camera hardware detected at ${probe.device || "auto"}, but the local MJPEG stream service is not responding. Start `}
                            <code className="geo-inline-code">buttersauce-camera</code>
                            {" or switch to Screen source."}
                          </>
                        ) : (
                          <>
                            {"Could not reach the local camera stream service. Verify "}
                            <code className="geo-inline-code">buttersauce-camera</code>
                            {" is running, or switch to Screen source."}
                          </>
                        )}
                      </div>
                      <div style={{ display: "flex", gap: 8 }}>
                        <button
                          type="button"
                          data-testid="vis-offline-retry"
                          className="geo-ui-btn primary"
                          onClick={() => void refreshTelemetry({ forceFrame: true })}
                        >
                          <RefreshCw size={12} /> Retry Connection
                        </button>
                        <button
                          type="button"
                          data-testid="vis-offline-copy-diag"
                          className="geo-ui-btn"
                          onClick={() =>
                            void handleCopy(
                              "diag",
                              `Camera endpoint: ${privacyConfig.cameraBase}/stream/camera.info\nError: ${camErr || "unreachable"}\nDevice probe: ${probe?.device || "none"}`
                            )
                          }
                        >
                          {copiedKey === "diag" ? <Check size={12} /> : <Copy size={12} />}
                          {copiedKey === "diag" ? "Copied" : "Copy Diagnostics"}
                        </button>
                      </div>
                    </>
                  )}
                  <details className="mem-diag-details">
                    <summary>Technical diagnostics</summary>
                    <pre className="mem-diag-pre">
                      {[
                        `Endpoint: ${privacyConfig.cameraBase}/stream/camera.info`,
                        camErr ? `Error: ${camErr}` : null,
                        probe ? `Hardware probe: video0=${probe.video0}, brio=${probe.brioUsb}, device=${probe.device || "none"}` : null,
                      ]
                        .filter(Boolean)
                        .join("\n")}
                    </pre>
                  </details>
                </div>
              ) : source === "split" ? (
                <div
                  data-testid="vis-state-split"
                  style={{
                    display: "grid",
                    gridTemplateColumns: "1fr 1fr",
                    gap: 10,
                    width: "100%",
                    height: "100%",
                    padding: 10,
                    boxSizing: "border-box",
                  }}
                >
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      border: "1px solid var(--border-subtle)",
                      borderRadius: 8,
                      overflow: "hidden",
                      background: "var(--bg-canvas)",
                    }}
                  >
                    <div className="vis-stage-header" style={{ padding: "6px 10px" }}>
                      <span className="vis-stage-title">
                        <Camera size={12} /> Live Camera{" "}
                        {camTransport === "fallback_snapshot" ? "(FALLBACK SNAPSHOT)" : "(MJPEG)"}
                      </span>
                      <span className="vis-stage-meta mono">
                        {camInfo?.fpsActual ? `${camInfo.fpsActual.toFixed(1)} fps` : "—"}
                      </span>
                    </div>
                    <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center", overflow: "hidden" }}>
                      {frameSrc && !camOffline ? (
                        <img
                          src={frameSrc}
                          alt="Split live camera feed"
                          data-testid="vis-split-cam-img"
                          style={{ width: "100%", height: "100%", objectFit: "contain" }}
                        />
                      ) : (
                        <div className="vis-analysis-empty">Camera offline or paused</div>
                      )}
                    </div>
                  </div>

                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      border: "1px solid var(--border-subtle)",
                      borderRadius: 8,
                      overflow: "hidden",
                      background: "var(--bg-canvas)",
                    }}
                  >
                    <div className="vis-stage-header" style={{ padding: "6px 10px", gap: 8 }}>
                      <span className="vis-stage-title" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                        <Monitor size={12} />{" "}
                        {screenStats.window_title
                          ? `Live Screen · ${screenStats.window_title}`
                          : "Live Screen (MJPEG)"}
                      </span>
                      <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                        <select
                          aria-label="Screen capture target window"
                          data-testid="vis-screen-target-select"
                          value={pinnedWindowId === null ? "" : String(pinnedWindowId)}
                          onChange={(e) => {
                            const val = e.target.value;
                            setPinnedWindowId(val ? Number(val) : null);
                          }}
                          style={{
                            background: "var(--bg-surface)",
                            color: "var(--text-primary)",
                            border: "1px solid var(--border-subtle)",
                            borderRadius: 4,
                            fontSize: 11,
                            padding: "2px 6px",
                            maxWidth: 180,
                          }}
                        >
                          <option value="">Auto (Working Window)</option>
                          {openWindows
                            .filter((w) => !w.is_self && !w.sensitive)
                            .map((w) => (
                              <option key={w.id} value={w.id}>
                                {w.title}
                              </option>
                            ))}
                        </select>
                        <span className="vis-stage-meta mono" data-testid="vis-split-screen-seq">
                          {`Seq #${screenStats.seq} · ${formatBytes(screenStats.bytes_sent)}`}
                        </span>
                      </div>
                    </div>
                    <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center", overflow: "hidden" }}>
                      {screenStreamUrl ? (
                        <img
                          src={screenStreamUrl}
                          alt="Split live screen stream"
                          data-testid="vis-split-screen-img"
                          style={{ width: "100%", height: "100%", objectFit: "contain" }}
                        />
                      ) : (
                        <div className="vis-analysis-empty">
                          {screenStreamErr || "Connecting live screen stream…"}
                        </div>
                      )}
                    </div>
                  </div>
                </div>
              ) : source === "screen" ? (
                <div
                  data-testid="vis-state-screen"
                  style={{
                    width: "100%",
                    height: "100%",
                    display: "flex",
                    flexDirection: "column",
                    alignItems: "center",
                    justifyContent: "center",
                    position: "relative",
                  }}
                >
                  {screenStreamUrl ? (
                    <img
                      src={screenStreamUrl}
                      alt="Live desktop screen stream"
                      data-testid="vis-screen-img"
                      style={{
                        width: "100%",
                        height: "100%",
                        objectFit: "contain",
                      }}
                      onError={() => setScreenStreamErr("Screen stream interrupted or blocked by allowlist (403).")}
                    />
                  ) : (
                    <div className="vis-offline-card">
                      <Monitor size={26} color="var(--accent)" />
                      <div className="mem-empty-title">
                        {paused ? "Screen Stream Paused" : "Connecting Live Screen Stream"}
                      </div>
                      <div className="mem-empty-desc">
                        {screenStreamErr ||
                          "Streaming real X11 desktop frames via scoped loopback MJPEG token."}
                      </div>
                      <button
                        type="button"
                        className="geo-ui-btn primary"
                        data-testid="vis-screen-reconnect"
                        onClick={() => void connectScreenStream()}
                      >
                        <RefreshCw size={12} /> Reconnect Stream
                      </button>
                    </div>
                  )}
                  <div
                    data-testid="vis-screen-hud-bar"
                    style={{
                      position: "absolute",
                      bottom: 10,
                      left: 12,
                      right: 12,
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      padding: "6px 10px",
                      borderRadius: 6,
                      background: "var(--bg-elevated)",
                      border: "1px solid var(--border-subtle)",
                      fontSize: 11,
                    }}
                  >
                    <span className="mono">
                      {`LIVE MJPEG · Seq #${screenStats.seq} · ${formatBytes(screenStats.bytes_sent)} · ${screenStats.window_title || sessionStatus.focusedWindow || "Active Desktop"}`}
                    </span>
                    <span className="mono">
                      {allowlistEnforced ? "Allowlist Enforced" : "Open Capture"}
                    </span>
                  </div>
                </div>
              ) : loading ? (
                <div className="mem-skeleton" style={{ width: "60%" }} data-testid="vis-state-loading">
                  <div className="mem-skel-bar" style={{ width: "45%" }} />
                  <div className="mem-skel-bar" style={{ width: "80%" }} />
                  <div className="mem-skel-bar" style={{ width: "62%" }} />
                </div>
              ) : frameSrc ? (
                <>
                  <img
                    src={frameSrc}
                    alt="Live camera feed"
                    data-testid="vis-frame-img"
                    className="vis-frame-img"
                    style={{
                      left: `${frameRect.left}px`,
                      top: `${frameRect.top}px`,
                      width: `${frameRect.width}px`,
                      height: `${frameRect.height}px`,
                    }}
                    onLoad={(e) => {
                      const img = e.currentTarget;
                      if (img.naturalWidth > 0 && img.naturalHeight > 0) {
                        setNaturalSize((prev) =>
                          prev.w === img.naturalWidth && prev.h === img.naturalHeight
                            ? prev
                            : { w: img.naturalWidth, h: img.naturalHeight }
                        );
                      }
                    }}
                    onError={() => {
                      if (!paused && camTransport === "mjpeg") {
                        void fetchCameraFrame(privacyConfig, true);
                      }
                    }}
                  />
                  {camTransport === "fallback_snapshot" ? (
                    <span
                      data-testid="vis-fallback-snapshot-badge"
                      className="settings-status-pill warn"
                      style={{ position: "absolute", top: 10, left: 10, zIndex: 5 }}
                    >
                      FALLBACK SNAPSHOT
                    </span>
                  ) : null}

                  {/* Calibrated object-contain detection SVG overlay */}
                  {showOverlay && overlayLayout.boxes.length > 0 && (
                    <svg
                      className="vis-overlay-svg"
                      width={stageSize.w}
                      height={stageSize.h}
                      viewBox={`0 0 ${stageSize.w} ${stageSize.h}`}
                      data-testid="vis-overlay-svg"
                    >
                      <g data-testid="vis-boxes-layer">
                        {overlayLayout.boxes.map((b) => (
                          <g
                            key={b.id}
                            data-testid={`vis-box-${b.id}`}
                            data-vis-box={b.id}
                            style={{ cursor: "pointer" }}
                            onClick={(e) => {
                              e.stopPropagation();
                              setSelectedDetId(b.id);
                            }}
                          >
                            <rect
                              x={b.x}
                              y={b.y}
                              width={b.w}
                              height={b.h}
                              fill={b.isSelected ? "rgba(56, 189, 248, 0.16)" : "rgba(9, 14, 26, 0.06)"}
                              stroke={b.isSelected ? "#f8fafc" : b.color}
                              strokeWidth={b.isSelected ? 2.4 : 1.7}
                              rx={2}
                            />
                            {b.isSelected && (
                              <rect
                                x={b.x - 2}
                                y={b.y - 2}
                                width={b.w + 4}
                                height={b.h + 4}
                                fill="none"
                                stroke={b.color}
                                strokeWidth={1.2}
                                strokeDasharray="4 3"
                                rx={3}
                              />
                            )}
                          </g>
                        ))}
                      </g>

                      <g data-testid="vis-labels-layer">
                        {overlayLayout.labels.map((lbl) => (
                          <g
                            key={`lbl-${lbl.id}`}
                            data-vis-label={lbl.id}
                            style={{ cursor: "pointer" }}
                            onClick={(e) => {
                              e.stopPropagation();
                              setSelectedDetId(lbl.id);
                            }}
                          >
                            <rect
                              x={lbl.x}
                              y={lbl.y}
                              width={lbl.width}
                              height={lbl.height}
                              rx={4}
                              fill={lbl.isSelected ? "rgba(14, 116, 144, 0.95)" : "rgba(9, 14, 26, 0.92)"}
                              stroke={lbl.isSelected ? "#f8fafc" : lbl.color}
                              strokeWidth={1}
                            />
                            <text
                              x={lbl.x + lbl.width / 2}
                              y={lbl.y + 13.5}
                              textAnchor="middle"
                              fill={lbl.isSelected ? "#f8fafc" : "#e2e8f0"}
                              fontFamily="var(--font-sans)"
                              fontSize={10}
                              fontWeight={600}
                            >
                              {lbl.text}
                            </text>
                          </g>
                        ))}
                      </g>
                    </svg>
                  )}

                  {paused && (
                    <div className="vis-paused-chip" data-testid="vis-paused-chip">
                      <Pause size={11} /> STREAM PAUSED
                    </div>
                  )}
                </>
              ) : (
                <div className="mem-empty-state" data-testid="vis-state-awaiting">
                  <Camera size={24} color="#f59e0b" />
                  <div className="mem-empty-title">Awaiting Video Frame</div>
                  <div className="mem-empty-desc">
                    Camera endpoint responded, waiting for the first buffered frame from{" "}
                    <code className="geo-inline-code">{camInfo?.device || "auto"}</code>.
                  </div>
                </div>
              )}
            </div>

            {!isCameraOfflineView && (
              <div className="vis-stage-footer" data-testid="vis-stage-footer">
                <span className="vis-stage-meta">
                  {source === "camera" && camInfo ? (
                    <>
                      <span>{`Activity: ${paused ? "Paused" : formatHumanLabel(camInfo.activity)}`}</span>
                      <span>·</span>
                      <span>{`Peak 2s: ${camInfo.motionPeak2s.toFixed(1)}%`}</span>
                      <span>·</span>
                      <span>{`Buffer: ${camInfo.bufferedFrames} frames`}</span>
                    </>
                  ) : (
                    <span>{`Firewall: ${privacyBadge.detail}`}</span>
                  )}
                </span>
                <span className="vis-stage-meta">
                  {source === "camera"
                    ? !showOverlay
                      ? "Overlay hidden"
                      : detections.length > 0
                        ? `${detections.length} ${detections.length === 1 ? "box" : "boxes"} aligned to ${naturalSize.w}×${naturalSize.h}`
                        : "0 detections"
                    : privacyBadge.mode === "cloud"
                      ? `Active route: ${formatHumanLabel(privacyConfig.cloudProvider)}`
                      : `Local model: ${privacyConfig.localVisionModel}`}
                </span>
              </div>
            )}
          </section>

          {/* Right-hand Framed Inspector: Vision Analysis + Detections */}
          {!isCameraOfflineView && (
            <aside className="vis-inspector" data-testid="vis-inspector" aria-label="Vision Inspector">
              {/* Analysis Card */}
              <section className="vis-card grow" data-testid="vis-analysis-card">
                <div className="vis-card-head">
                  <span className="vis-card-title">
                    <Eye size={12} /> Vision Analysis
                  </span>
                  <button
                    type="button"
                    data-testid="vis-copy-analysis"
                    className="geo-ui-btn"
                    disabled={!analysisResult}
                    onClick={() =>
                      void handleCopy(
                        "analysis",
                        analysisResult
                          ? `[${analysisResult.model}] ${analysisResult.analysis}`
                          : ""
                      )
                    }
                  >
                    {copiedKey === "analysis" ? <Check size={11} /> : <Copy size={11} />}
                    {copiedKey === "analysis" ? "Copied" : "Copy"}
                  </button>
                </div>

                <dl className="mem-meta-grid">
                  <div>
                    <dt>Model</dt>
                    <dd className="mem-mono" data-testid="vis-analysis-model">
                      {analysisResult?.model || "—"}
                    </dd>
                  </div>
                  <div>
                    <dt>Provider / Mode</dt>
                    <dd className="mem-mono" data-testid="vis-analysis-provider">
                      {analysisResult
                        ? `${analysisResult.provider}`
                        : "—"}
                    </dd>
                  </div>
                  <div>
                    <dt>Latency</dt>
                    <dd className="mem-mono mem-tabular" data-testid="vis-analysis-latency">
                      {analysisResult ? formatLatencyMs(analysisResult.latencyMs) : "—"}
                    </dd>
                  </div>
                  <div>
                    <dt>Payload</dt>
                    <dd className="mem-mono mem-tabular">
                      {analysisResult
                        ? `${analysisResult.framesAnalyzed ?? 1}f · ${formatBytes(analysisResult.bytes)}`
                        : "—"}
                    </dd>
                  </div>
                </dl>

                {analyzeErr ? (
                  <div className="vis-analysis-err" data-testid="vis-analysis-error">
                    <div>{analyzeErr}</div>
                    <div style={{ display: "flex", gap: 6 }}>
                      <button
                        type="button"
                        className="geo-ui-btn"
                        onClick={() => void handleAnalyze()}
                        disabled={analyzing}
                      >
                        Retry
                      </button>
                    </div>
                  </div>
                ) : analysisResult ? (
                  <div className="vis-analysis-body" data-testid="vis-analysis-text">
                    {analysisResult.analysis}
                  </div>
                ) : (
                  <div className="vis-analysis-body vis-analysis-empty" data-testid="vis-analysis-empty">
                    No analysis recorded yet. Click{" "}
                    {source === "camera" ? "Analyze Frame" : "Analyze Screen"} to inspect the active viewport.
                  </div>
                )}
              </section>

              {/* Detections Card */}
              <section className="vis-card grow" data-testid="vis-detections-card">
                <div className="vis-card-head">
                  <span className="vis-card-title">
                    <Layers size={12} /> Detections
                    <span className="vis-count-chip" data-testid="vis-det-count">
                      {source !== "screen" ? detections.length : 0}
                    </span>
                  </span>
                  {selectedDet && (
                    <button
                      type="button"
                      data-testid="vis-det-clear"
                      className="hud-icon-btn"
                      onClick={() => setSelectedDetId(null)}
                      title="Clear selection (Esc)"
                      aria-label="Clear selection"
                    >
                      <X size={12} />
                    </button>
                  )}
                </div>

                {source === "screen" ? (
                  <div className="vis-analysis-empty">
                    Real-time bounding-box detections apply to the live camera feed.
                  </div>
                ) : detections.length === 0 ? (
                  <div className="vis-analysis-empty" data-testid="vis-det-empty">
                    No active detections in the current camera frame.
                  </div>
                ) : (
                  <>
                    <div className="vis-det-list" data-testid="vis-det-list">
                      {detections.map((d, idx) => {
                        const isSel = selectedDetId === d.id;
                        const boxMatch = overlayLayout.boxes[idx];
                        const color = boxMatch?.color || "#38bdf8";
                        return (
                          <button
                            key={d.id}
                            type="button"
                            data-testid={`vis-det-row-${d.id}`}
                            className={`vis-det-row${isSel ? " selected" : ""}`}
                            onClick={() => setSelectedDetId(isSel ? null : d.id)}
                          >
                            <span className="vis-det-left">
                              <span className="vis-det-dot" style={{ background: color }} />
                              <span style={{ minWidth: 0 }}>
                                <div className="vis-det-label">{d.label}</div>
                                <div className="vis-det-coords">
                                  {`${Math.round(d.x * naturalSize.w)},${Math.round(d.y * naturalSize.h)} · ${Math.round(d.w * naturalSize.w)}×${Math.round(d.h * naturalSize.h)} px`}
                                </div>
                              </span>
                            </span>
                            <span className="vis-det-conf">{`${Math.round(d.conf * 100)}%`}</span>
                          </button>
                        );
                      })}
                    </div>

                    {selectedDet && (
                      <div className="vis-det-detail" data-testid="vis-det-detail">
                        <div className="vis-det-detail-head">
                          <strong style={{ fontSize: 12, color: "#f8fafc" }}>
                            {selectedDet.label}
                          </strong>
                          <button
                            type="button"
                            data-testid="vis-copy-det"
                            className="geo-ui-btn"
                            onClick={() =>
                              void handleCopy(
                                "det",
                                `${selectedDet.label} (${Math.round(selectedDet.conf * 100)}%) norm=[${selectedDet.x.toFixed(3)}, ${selectedDet.y.toFixed(3)}, ${selectedDet.w.toFixed(3)}, ${selectedDet.h.toFixed(3)}] px=[${Math.round(selectedDet.x * naturalSize.w)}, ${Math.round(selectedDet.y * naturalSize.h)}, ${Math.round(selectedDet.w * naturalSize.w)}, ${Math.round(selectedDet.h * naturalSize.h)}]`
                              )
                            }
                          >
                            {copiedKey === "det" ? <Check size={11} /> : <Copy size={11} />}
                            {copiedKey === "det" ? "Copied" : "Copy Box"}
                          </button>
                        </div>
                        <dl className="mem-meta-grid">
                          <div>
                            <dt>Confidence</dt>
                            <dd className="mem-mono mem-tabular">{`${Math.round(selectedDet.conf * 100)}%`}</dd>
                          </div>
                          <div>
                            <dt>Pixel Box</dt>
                            <dd className="mem-mono mem-tabular">
                              {`${Math.round(selectedDet.x * naturalSize.w)},${Math.round(selectedDet.y * naturalSize.h)} · ${Math.round(selectedDet.w * naturalSize.w)}×${Math.round(selectedDet.h * naturalSize.h)}`}
                            </dd>
                          </div>
                        </dl>
                      </div>
                    )}
                  </>
                )}
              </section>

              {/* Presence-Token Desktop Action Approval Card */}
              {(pendingPresence || presenceMsg) && (
                <section className="vis-card" data-testid="vis-presence-card">
                  <div className="vis-card-head">
                    <span className="vis-card-title">
                      <Lock size={12} /> Presence-Token Approval
                    </span>
                  </div>
                  {pendingPresence ? (
                    <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                      <div className="mono" style={{ fontSize: 12 }}>
                        {pendingPresence.action.toUpperCase()} on window {pendingPresence.window_id}
                        {pendingPresence.text ? ` · "${pendingPresence.text}"` : ""}
                      </div>
                      <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                        {pendingPresence.expired
                          ? "Expired — will reject (409)"
                          : `TTL ${(pendingPresence.remaining_ms / 1000).toFixed(1)}s remaining`}
                      </div>
                      <div style={{ display: "flex", gap: 6 }}>
                        <button
                          type="button"
                          className="geo-ui-btn primary"
                          data-testid="vis-presence-approve"
                          disabled={presenceBusy}
                          onClick={() => void handlePresenceDecision("approve")}
                        >
                          Approve
                        </button>
                        <button
                          type="button"
                          className="geo-ui-btn"
                          data-testid="vis-presence-deny"
                          disabled={presenceBusy}
                          onClick={() => void handlePresenceDecision("deny")}
                        >
                          Deny
                        </button>
                      </div>
                    </div>
                  ) : null}
                  {presenceMsg ? (
                    <div className="vis-analysis-empty" data-testid="vis-presence-msg" style={{ marginTop: 4 }}>
                      {presenceMsg}
                    </div>
                  ) : null}
                </section>
              )}

              {/* Continuous Watch Mode & Live Vision Timeline */}
              <section className="vis-card" data-testid="vis-timeline-card">
                <div className="vis-card-head">
                  <span className="vis-card-title">
                    <Radio size={12} /> Watch Mode & Timeline
                  </span>
                  <button
                    type="button"
                    data-testid="vis-watch-toggle"
                    className={`geo-ui-btn${watchEnabled ? " active" : ""}`}
                    onClick={() => void handleToggleWatchMode(!watchEnabled)}
                  >
                    {watchEnabled ? "Watch ON" : "Watch OFF"}
                  </button>
                </div>
                <div style={{ fontSize: 11, color: "var(--text-secondary)", marginBottom: 6 }}>
                  {watchPausedByStandby
                    ? "Paused by Autonomy Standby mode"
                    : `Autonomy: ${
                        watchAutonomyMode.toLowerCase().replace(/[^a-z]/g, "") === "askfirst"
                          ? "Ask-First"
                          : formatHumanLabel(watchAutonomyMode)
                      } · ${privacyConfig.localOnly ? "Local Vision Only" : "Adaptive"}`}
                </div>
                {timelineEntries.length === 0 ? (
                  <div className="vis-analysis-empty" data-testid="vis-timeline-empty">
                    No visual observations logged yet. Enable Watch Mode or run Analyze.
                  </div>
                ) : (
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }} data-testid="vis-timeline-list">
                    {timelineEntries.slice(0, 4).map((ev, i) => (
                      <div
                        key={`${ev.ts_local}-${i}`}
                        style={{
                          padding: "6px 8px",
                          borderRadius: 6,
                          border: "1px solid var(--border-subtle)",
                          fontSize: 11,
                        }}
                      >
                        <div className="mono" style={{ fontSize: 10, color: "var(--text-muted)" }}>
                          {ev.ts_local} · {ev.source} · {ev.model}
                          {ev.latency_ms > 0 ? ` · ${ev.latency_ms}ms` : ""}
                        </div>
                        <div style={{ marginTop: 2 }}>{ev.summary}</div>
                      </div>
                    ))}
                  </div>
                )}
              </section>

              {/* Window Allowlist Card */}
              <section className="vis-card" data-testid="vis-allowlist-card">
                <div className="vis-card-head">
                  <span className="vis-card-title">
                    <Shield size={12} /> Window Allowlist
                  </span>
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 11 }}>
                    <input
                      type="checkbox"
                      data-testid="vis-allowlist-enforce"
                      checked={allowlistEnforced}
                      onChange={(e) => void handleToggleAllowlistEnforced(e.target.checked)}
                    />
                    Enforce
                  </label>
                </div>
                {openWindows.length === 0 ? (
                  <div className="vis-analysis-empty">No X11 windows reported.</div>
                ) : (
                  <div style={{ display: "flex", flexDirection: "column", gap: 4, maxHeight: 130, overflowY: "auto" }} data-testid="vis-windows-list">
                    {openWindows.filter((w) => !w.is_self).slice(0, 8).map((w) => {
                      const numId = Number(w.id);
                      const isPinned = pinnedWindowId !== null && pinnedWindowId === numId;
                      return (
                        <div
                          key={w.id}
                          style={{
                            display: "flex",
                            justifyContent: "space-between",
                            alignItems: "center",
                            gap: 6,
                            fontSize: 11,
                            padding: "3px 6px",
                            borderRadius: 4,
                            border: isPinned
                              ? "1px solid var(--accent)"
                              : "1px solid var(--border-subtle)",
                          }}
                        >
                          <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                            {w.title} {w.sensitive ? "(Sensitive)" : ""}
                          </span>
                          <div style={{ display: "inline-flex", gap: 4, flexShrink: 0 }}>
                            <button
                              type="button"
                              className={`geo-ui-btn${isPinned ? " active" : ""}`}
                              data-testid={`vis-win-pin-${w.id}`}
                              disabled={w.sensitive}
                              title="Pin this window as the live Screen capture target"
                              onClick={() => setPinnedWindowId(isPinned ? null : numId)}
                            >
                              {isPinned ? "Pinned" : "Target"}
                            </button>
                            <button
                              type="button"
                              className={`geo-ui-btn${w.allowed ? " active" : ""}`}
                              data-testid={`vis-win-allow-${w.id}`}
                              disabled={w.sensitive}
                              onClick={() => void handleToggleWindowAllow(w.id, !w.allowed)}
                            >
                              {w.allowed ? "Allowed" : "Allow"}
                            </button>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}
              </section>
            </aside>
          )}
        </div>
      </div>
    </PaneShell>
  );
}
