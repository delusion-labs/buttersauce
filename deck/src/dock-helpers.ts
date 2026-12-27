import type { ArcMode } from "./components/ArcReactor";

export interface DockTelemetryMetrics {
  cpuText: string;
  ramText: string;
  gpuText: string;
  modelText: string;
  modelFull: string;
  iphoneState: "up" | "idle" | "offline";
  iphoneText: string;
  pairingUrl: string;
  pairingIsTailscale: boolean;
  worktrees: number;
  busOk: boolean;
  localOnly: boolean;
  gpuThrottled: boolean;
}

export interface DockCoreResolution {
  mode: ArcMode;
  label: string;
  tone: "idle" | "live" | "warn" | "error";
}

function finiteNumber(v: unknown): number | null {
  if (typeof v === "number" && Number.isFinite(v)) return v;
  if (typeof v === "string" && v.trim() !== "") {
    const n = Number(v);
    if (Number.isFinite(n)) return n;
  }
  return null;
}

export function formatDockEnum(raw: string | null | undefined, fallback = "—"): string {
  const s = String(raw ?? "").trim();
  if (!s) return fallback;
  const low = s.toLowerCase();
  const known: Record<string, string> = {
    tool_grounded: "Tool Grounded",
    verified: "Verified",
    unverified: "Unverified",
    fail: "Failed",
    failed: "Failed",
    idle: "Idle",
    ready_to_merge: "Ready to Merge",
    waiting_approval: "Awaiting Approval",
    approval_required: "Approval Required",
    read_only: "Read Only",
    queued: "Queued",
    planning: "Planning",
    running: "Running",
    completed: "Completed",
    cancelled: "Cancelled",
    daftpunk: "Vocoder",
    natural: "Natural",
    auto: "Auto",
    en: "English",
    pt: "Portuguese",
    it: "Italian",
    local_only: "Local Only",
    up: "Connected",
    offline: "Offline",
    heard: "Heard",
    thought: "Thought",
    tool: "Action",
    speak: "Reply",
    err: "Error",
    sys: "System",
    hive: "Hive",
    ask: "Ask",
    stop: "Interrupt",
    sentinel: "Sentinel",
    ctx: "Context",
  };
  if (known[low]) return known[low];
  return s
    .replace(/[_-]+/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .replace(/\b\w/g, (ch) => ch.toUpperCase());
}

export function formatVoiceFxLabel(mode: "daftpunk" | "natural"): string {
  return mode === "daftpunk" ? "Vocoder" : "Natural";
}

export function formatLanguageLockLabel(code: string): string {
  const norm = String(code || "auto").trim().toLowerCase();
  switch (norm) {
    case "en":
      return "EN";
    case "pt":
      return "PT";
    case "it":
      return "IT";
    default:
      return "Auto";
  }
}

export function resolveDockCoreState(input: {
  offline: boolean;
  degraded: boolean;
  rawVoiceMode?: string | null;
  activeTool?: boolean;
  askBusy?: boolean;
}): DockCoreResolution {
  if (input.offline) {
    return { mode: "offline", label: "Offline", tone: "error" };
  }
  const low = String(input.rawVoiceMode ?? "").trim().toLowerCase();
  if (low.includes("speak")) {
    return { mode: "speaking", label: "Speaking", tone: "live" };
  }
  if (input.activeTool || low.includes("tool")) {
    return { mode: "tool", label: "Tool Active", tone: "live" };
  }
  if (input.askBusy || low.includes("think")) {
    return { mode: "thinking", label: "Thinking", tone: "live" };
  }
  if (low.includes("hear") || low.includes("listen")) {
    return { mode: "listening", label: "Listening", tone: "live" };
  }
  if (input.degraded) {
    return { mode: "degraded", label: "Degraded", tone: "warn" };
  }
  return { mode: "idle", label: "Idle", tone: "idle" };
}

export function parseTelemetryMetrics(raw: Record<string, unknown> | null | undefined): DockTelemetryMetrics {
  const t = raw && typeof raw === "object" ? raw : {};
  const hive = (t.hive && typeof t.hive === "object" ? t.hive : {}) as Record<string, unknown>;

  // CPU: real backend returns hive.cpu.percent (fallback to legacy usage_pct/cpu_pct)
  const cpuObj = (hive.cpu && typeof hive.cpu === "object" ? hive.cpu : {}) as Record<string, unknown>;
  const cpuPct =
    finiteNumber(cpuObj.percent) ??
    finiteNumber(cpuObj.usage_pct) ??
    finiteNumber(hive.cpu_pct);
  const cpuText = cpuPct !== null ? `${Math.round(cpuPct)}%` : "—";

  // RAM: real backend returns hive.mem.{used_gb, total_gb} (fallback to legacy ram.{used_gb, total_gb})
  const memObj = (
    hive.mem && typeof hive.mem === "object"
      ? hive.mem
      : hive.ram && typeof hive.ram === "object"
        ? hive.ram
        : {}
  ) as Record<string, unknown>;
  const ramUsed = finiteNumber(memObj.used_gb) ?? finiteNumber(hive.ram_used_gb);
  const ramTot = finiteNumber(memObj.total_gb) ?? finiteNumber(hive.ram_total_gb);
  const ramText =
    ramUsed !== null && ramTot !== null && ramTot > 0
      ? `${ramUsed.toFixed(1)}/${ramTot.toFixed(0)}G`
      : "—";

  // GPU: real backend returns hive.gpu.{util, mem_free_mb, mem_total_mb} or top-level gpu_util / gpu_free_mib
  const gpuObj = (hive.gpu && typeof hive.gpu === "object" ? hive.gpu : {}) as Record<string, unknown>;
  const gpuUtil = finiteNumber(t.gpu_util) ?? finiteNumber(gpuObj.util);
  const gpuFreeMb = finiteNumber(t.gpu_free_mib) ?? finiteNumber(gpuObj.mem_free_mb);
  let gpuText = "—";
  if (gpuUtil !== null && gpuFreeMb !== null) {
    gpuText = `${Math.round(gpuUtil)}% · ${(gpuFreeMb / 1024).toFixed(1)}G`;
  } else if (gpuFreeMb !== null) {
    gpuText = `${(gpuFreeMb / 1024).toFixed(1)}G free`;
  } else if (gpuUtil !== null) {
    gpuText = `${Math.round(gpuUtil)}%`;
  }

  // Active local model from provider_pool or ollama_ps
  const poolObj = (
    hive.provider_pool && typeof hive.provider_pool === "object" ? hive.provider_pool : {}
  ) as Record<string, unknown>;
  const ollamaObj = (
    hive.ollama_ps && typeof hive.ollama_ps === "object" ? hive.ollama_ps : {}
  ) as Record<string, unknown>;
  const ollamaModels = Array.isArray(ollamaObj.models) ? ollamaObj.models : [];
  const firstLoadedModel =
    ollamaModels.length > 0 && ollamaModels[0] && typeof ollamaModels[0] === "object"
      ? String((ollamaModels[0] as Record<string, unknown>).name || "").trim()
      : "";
  const modelFull =
    String(poolObj.local_model || "").trim() ||
    firstLoadedModel ||
    "";
  const modelText = modelFull || "—";

  // iPhone / Tailscale pairing state
  const rawIphone = String(t.iphone ?? "").trim().toLowerCase();
  const peersObj = (
    hive.tailscale_peers && typeof hive.tailscale_peers === "object" ? hive.tailscale_peers : {}
  ) as Record<string, unknown>;
  let iphoneState: "up" | "idle" | "offline" = "offline";
  if (rawIphone === "up" || rawIphone.includes("up") || Boolean(peersObj.iphone_online)) {
    iphoneState = "up";
  } else if (rawIphone === "idle" || Boolean(peersObj.ok)) {
    iphoneState = "idle";
  }
  const iphoneText =
    iphoneState === "up" ? "Connected" : iphoneState === "idle" ? "Idle" : "Offline";

  const tsObj = (
    hive.tailscale && typeof hive.tailscale === "object" ? hive.tailscale : {}
  ) as Record<string, unknown>;
  const tsIpv4 = typeof tsObj.ipv4 === "string" && tsObj.ipv4.trim() ? tsObj.ipv4.trim() : "";
  const lanObj = (
    hive.lan && typeof hive.lan === "object" ? hive.lan : {}
  ) as Record<string, unknown>;
  const lanIpv4 = typeof lanObj.ipv4 === "string" && lanObj.ipv4.trim() ? lanObj.ipv4.trim() : "";
  const pairingIsTailscale = Boolean(tsIpv4);
  const pairingUrl = tsIpv4
    ? `http://${tsIpv4}:7855/mobile`
    : lanIpv4 && lanIpv4 !== "127.0.0.1"
      ? `http://${lanIpv4}:7855/mobile`
      : "http://127.0.0.1:7855/mobile";

  const wtVal = finiteNumber(t.worktrees) ?? finiteNumber(hive.worktrees) ?? 0;
  const worktrees = Math.max(0, Math.floor(wtVal));
  const busOk = Boolean(t.bus_ok);
  const localOnly = Boolean(t.local_only);
  const gpuThrottled = Boolean(poolObj.gpu_throttled);

  return {
    cpuText,
    ramText,
    gpuText,
    modelText,
    modelFull,
    iphoneState,
    iphoneText,
    pairingUrl,
    pairingIsTailscale,
    worktrees,
    busOk,
    localOnly,
    gpuThrottled,
  };
}

/**
 * Pure deterministic bar computation for the DPR-scaled dock waveform.
 * Strictly returns `active: false` (flat hairline) when idle, offline,
 * or when no real audio wave/RMS signal is present — zero fake animation.
 */
export function computeWaveformBars(
  input: { mode: ArcMode; rms: number; wave: number[] },
  barCount = 24
): { active: boolean; bars: number[] } {
  const n = Math.max(4, Math.min(64, Math.floor(barCount)));
  const rms = Number.isFinite(input.rms) ? Math.max(0, input.rms) : 0;
  const wave = Array.isArray(input.wave)
    ? input.wave.filter((v) => typeof v === "number" && Number.isFinite(v))
    : [];
  const voiceActive = input.mode === "listening" || input.mode === "speaking";
  const hasRealSignal =
    voiceActive && (rms > 0.001 || wave.some((v) => Math.abs(v) > 0.001));

  if (!hasRealSignal) {
    return { active: false, bars: new Array(n).fill(0) };
  }

  const bars: number[] = [];
  for (let i = 0; i < n; i++) {
    let amp = 0;
    if (wave.length > 0) {
      const sample = Math.abs(wave[i % wave.length] ?? 0);
      amp = Math.min(1, sample * 14 + rms * 5);
    } else {
      // Real RMS scalar without waveform samples: render uniform deterministic level
      // tapered gently at edges purely from real RMS (no time-based oscillation).
      const centerDist = Math.abs((i + 0.5) / n - 0.5) * 2;
      const envelope = Math.max(0.25, 1 - centerDist * 0.65);
      amp = Math.min(1, rms * 12 * envelope);
    }
    bars.push(Number(amp.toFixed(4)));
  }
  return { active: true, bars };
}

export function normalizeRegistryRole(rawRole: string): string {
  const s = String(rawRole || "").trim();
  if (!s) return "";
  if (s.includes("_")) return s.toLowerCase();
  return s
    .replace(/([a-z0-9])([A-Z])/g, "$1_$2")
    .toLowerCase();
}

export function sanitizeDockError(err: unknown): { summary: string; detail: string } {
  const raw = String(err ?? "Unknown error").trim();
  const detail = raw || "Unknown error";
  const httpMatch = raw.match(/HTTP\s+(\d{3})(?::\s*(.*))?/i);
  if (httpMatch) {
    const code = httpMatch[1];
    let msg = (httpMatch[2] || "").trim();
    // Strip redundant trailing "(502)" / "HTTP 502" if already shown in badge
    msg = msg.replace(new RegExp(`\\s*\\(${code}\\)\\s*$`), "").trim();
    if (msg) {
      msg = msg.charAt(0).toUpperCase() + msg.slice(1);
    }
    const shortMsg = msg.length > 88 ? `${msg.slice(0, 85)}…` : msg;
    return {
      summary: shortMsg ? `${shortMsg} (HTTP ${code})` : `Backend returned HTTP ${code}`,
      detail,
    };
  }
  if (/connection refused|failed to connect|os error 111|timed out|network/i.test(raw)) {
    return {
      summary: "Hive backend unreachable on loopback",
      detail,
    };
  }
  const clean = raw.replace(/\s+/g, " ");
  return {
    summary: clean.length > 96 ? `${clean.slice(0, 93)}…` : clean,
    detail,
  };
}
