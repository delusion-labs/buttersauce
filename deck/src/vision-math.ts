/**
 * Pure object-contain viewport geometry, collision-free detection overlay layout,
 * privacy/firewall badge resolution, stream status/staleness logic, and human label
 * formatters for VisionCamPane (`U-01.4`).
 */

export type VisionSource = "camera" | "screen";

export interface DetectionInput {
  id?: string;
  label: string;
  conf: number;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface NormalizedDetection {
  id: string;
  rawLabel: string;
  label: string;
  conf: number;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface ContainRect {
  left: number;
  top: number;
  width: number;
  height: number;
  scale: number;
}

export interface PlacedDetectionBox {
  id: string;
  label: string;
  confPct: number;
  x: number;
  y: number;
  w: number;
  h: number;
  normX: number;
  normY: number;
  normW: number;
  normH: number;
  color: string;
  isSelected: boolean;
}

export interface PlacedDetectionLabel {
  id: string;
  text: string;
  x: number;
  y: number;
  width: number;
  height: number;
  color: string;
  isSelected: boolean;
}

export interface DetectionOverlayLayout {
  boxes: PlacedDetectionBox[];
  labels: PlacedDetectionLabel[];
}

export const STALE_FRAME_MS = 3000;

const DETECTION_PALETTE = [
  "#38bdf8", // sky
  "#10b981", // emerald
  "#a78bfa", // violet
  "#fb923c", // orange
  "#60a5fa", // blue
  "#f472b6", // rose
];

export function clamp01(v: number): number {
  if (!Number.isFinite(v)) return 0;
  return Math.max(0, Math.min(1, v));
}

/**
 * Exact `object-fit: contain` pixel rectangle inside `(containerW, containerH)`
 * for an image/stream of `(naturalW, naturalH)` at optional `zoom >= 1`.
 */
export function computeObjectContainRect(
  containerW: number,
  containerH: number,
  naturalW: number,
  naturalH: number,
  zoom = 1
): ContainRect {
  const cw = Math.max(1, Number.isFinite(containerW) ? containerW : 1);
  const ch = Math.max(1, Number.isFinite(containerH) ? containerH : 1);
  const nw = Math.max(1, Number.isFinite(naturalW) && naturalW > 0 ? naturalW : 1280);
  const nh = Math.max(1, Number.isFinite(naturalH) && naturalH > 0 ? naturalH : 720);
  const z = Number.isFinite(zoom) && zoom > 0 ? zoom : 1;

  const baseScale = Math.min(cw / nw, ch / nh);
  const scale = baseScale * z;
  const width = nw * scale;
  const height = nh * scale;
  const left = (cw - width) / 2;
  const top = (ch - height) / 2;
  return { left, top, width, height, scale };
}

/** Proportional sans-serif width estimator calibrated for semi-bold Linux WebKitGTK fonts (DejaVu/Inter). */
export function estimateSansWidthPx(text: string, fontSize = 10.5): number {
  let ems = 0;
  for (const ch of text) {
    if ("ilI1.,:;'|! ".includes(ch)) ems += 0.39;
    else if ("fjrt()-/".includes(ch)) ems += 0.50;
    else if ("mwMW@%".includes(ch)) ems += 0.96;
    else if (ch >= "A" && ch <= "Z") ems += 0.78;
    else ems += 0.68;
  }
  return Math.ceil(ems * fontSize);
}

const PRESERVED_ACRONYMS = new Set(["LED", "USB", "GPU", "CPU", "HDMI", "VLM", "ROI", "FPS", "OCR", "MJPEG", "UHD"]);

/** Format raw snake_case / enum / camera tokens into crisp human labels. */
export function formatHumanLabel(raw: string | null | undefined): string {
  if (!raw) return "—";
  const trimmed = raw.trim();
  if (!trimmed) return "—";
  const lower = trimmed.toLowerCase();
  if (lower === "mjpg" || lower === "mjpeg") return "MJPEG";
  if (lower === "4k") return "4K";
  if (lower === "720p" || lower === "1080p" || lower === "480p") return lower;
  if (lower === "init") return "Initializing";
  if (lower === "nim") return "NVIDIA NIM";
  if (lower === "openrouter") return "OpenRouter";
  if (lower === "gemini") return "Gemini";
  if (lower === "ollama" || lower === "local") return "Local Ollama";
  if (lower === "camera" || lower === "cam") return "Camera";
  if (lower === "screen") return "Screen";

  return trimmed
    .replace(/[_-]+/g, " ")
    .replace(/\s+/g, " ")
    .split(" ")
    .map((word) => {
      if (!word) return "";
      if (/^\d+p$/i.test(word)) return word.toLowerCase();
      const upper = word.toUpperCase();
      if (PRESERVED_ACRONYMS.has(upper)) return upper;
      if (/^[A-Z0-9]{2,5}$/.test(word)) return word;
      return word.charAt(0).toUpperCase() + word.slice(1).toLowerCase();
    })
    .join(" ");
}

export function formatProviderFromModel(model: string | null | undefined, fallback = "—"): string {
  if (!model || !model.trim()) return fallback;
  const m = model.toLowerCase();
  if (m.includes("gemini")) return "Gemini";
  if (m.includes("nvidia/") || m.includes("nemotron")) return "NVIDIA NIM";
  if (m.includes("openai/") || m.includes("google/gemma")) return "OpenRouter";
  if (m.includes("qwen") || m.includes("llava") || m.includes("minicpm") || m.includes(":")) {
    return "Local Ollama";
  }
  return fallback;
}

export function sanitizeVisionError(raw: string | null | undefined): string {
  if (!raw) return "";
  const trimmed = raw.trim();
  const dup = trimmed.match(/^HTTP\s+(\d{3})\s*:\s*http[_\s]+\1\b\s*(.*)$/i);
  if (dup) {
    const rest = dup[2].trim();
    return rest ? `HTTP ${dup[1]} · ${rest}` : `HTTP ${dup[1]}`;
  }
  return trimmed
    .replace(/^HTTP\s+(\d{3})\s*:\s*/i, "HTTP $1 · ")
    .replace(/\bhttp_(\d{3})\b/gi, "HTTP $1");
}

export function formatFrameAge(ageMs: number | null | undefined): string {
  if (ageMs === null || ageMs === undefined || !Number.isFinite(ageMs) || ageMs < 0) return "—";
  if (ageMs < 1000) return `${Math.round(ageMs)} ms`;
  if (ageMs < 60_000) return `${(ageMs / 1000).toFixed(1)}s`;
  const mins = Math.floor(ageMs / 60_000);
  const secs = Math.floor((ageMs % 60_000) / 1000);
  return secs > 0 ? `${mins}m ${secs}s` : `${mins}m`;
}

export function formatLatencyMs(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) return "—";
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(2)}s`;
}

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes < 0) return "—";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

export function normalizeDetections(raw: DetectionInput[] | null | undefined): NormalizedDetection[] {
  if (!Array.isArray(raw)) return [];
  const out: NormalizedDetection[] = [];
  for (let i = 0; i < raw.length; i++) {
    const d = raw[i];
    if (!d || typeof d !== "object") continue;
    const x = clamp01(Number(d.x));
    const y = clamp01(Number(d.y));
    const w = clamp01(Number(d.w));
    const h = clamp01(Number(d.h));
    if (w <= 0.002 || h <= 0.002) continue;
    const clampedW = Math.min(w, 1 - x);
    const clampedH = Math.min(h, 1 - y);
    if (clampedW <= 0.002 || clampedH <= 0.002) continue;
    const conf = clamp01(Number.isFinite(Number(d.conf)) ? Number(d.conf) : 0);
    const rawLabel = String(d.label || "object").trim();
    const id =
      typeof d.id === "string" && d.id.trim()
        ? d.id.trim()
        : `det-${i}-${rawLabel.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;
    out.push({
      id,
      rawLabel,
      label: formatHumanLabel(rawLabel),
      conf,
      x,
      y,
      w: clampedW,
      h: clampedH,
    });
  }
  return out;
}

function detectionColor(label: string | undefined | null, idx: number): string {
  const l = (label ?? "").toLowerCase();
  if (l.includes("motion")) return "#38bdf8";
  if (l.includes("person") || l.includes("face") || l.includes("hand")) return "#10b981";
  if (l.includes("screen") || l.includes("monitor") || l.includes("laptop")) return "#a78bfa";
  if (l.includes("text") || l.includes("book") || l.includes("doc")) return "#60a5fa";
  return DETECTION_PALETTE[idx % DETECTION_PALETTE.length];
}

function rectsOverlap(
  a: { x: number; y: number; w: number; h: number },
  b: { x: number; y: number; w: number; h: number },
  pad = 4
): boolean {
  return (
    a.x - pad < b.x + b.w &&
    a.x + a.w + pad > b.x &&
    a.y - pad < b.y + b.h &&
    a.y + a.h + pad > b.y
  );
}

/**
 * Project normalized detections strictly onto `frameRect` (exact `object-contain` bounds)
 * and place non-overlapping label pills (`lblOv === 0`) clamped inside `frameRect`.
 */
export function layoutVisionDetections(
  detections: NormalizedDetection[],
  frameRect: ContainRect,
  selectedId: string | null,
  showOverlay: boolean
): DetectionOverlayLayout {
  if (!showOverlay || detections.length === 0 || frameRect.width < 10 || frameRect.height < 10) {
    return { boxes: [], labels: [] };
  }

  const boxes: PlacedDetectionBox[] = detections.map((d, idx) => {
    const x = frameRect.left + d.x * frameRect.width;
    const y = frameRect.top + d.y * frameRect.height;
    const w = Math.max(6, d.w * frameRect.width);
    const h = Math.max(6, d.h * frameRect.height);
    return {
      id: d.id,
      label: d.label,
      confPct: Math.round(d.conf * 100),
      x,
      y,
      w,
      h,
      normX: d.x,
      normY: d.y,
      normW: d.w,
      normH: d.h,
      color: detectionColor(d.rawLabel, idx),
      isSelected: d.id === selectedId,
    };
  });

  // Order label placement: selected first, then highest confidence
  const labelOrder = [...boxes].sort((a, b) => {
    if (a.isSelected !== b.isSelected) return a.isSelected ? -1 : 1;
    return b.confPct - a.confPct;
  });

  const minX = frameRect.left + 4;
  const maxX = frameRect.left + frameRect.width - 4;
  const minY = frameRect.top + 4;
  const maxY = frameRect.top + frameRect.height - 4;

  const pillH = 20;
  const placed: Array<{ x: number; y: number; w: number; h: number }> = [];
  const labels: PlacedDetectionLabel[] = [];

  for (const b of labelOrder) {
    const rawLabel = b.label ?? "Object";
    const shortLabel = rawLabel.length > 22 ? `${rawLabel.slice(0, 21)}…` : rawLabel;
    const text = `${shortLabel} ${b.confPct}%`;
    const pillW = Math.max(58, Math.min(Math.floor(frameRect.width - 12), estimateSansWidthPx(text, 10) + 22));

    const clampX = (rawX: number) => Math.max(minX, Math.min(maxX - pillW, rawX));
    const clampY = (rawY: number) => Math.max(minY, Math.min(maxY - pillH, rawY));

    const candidates: Array<{ x: number; y: number }> = [
      { x: clampX(b.x), y: b.y - pillH - 3 }, // above top-left
      { x: clampX(b.x + 3), y: b.y + 3 }, // inside top-left
      { x: clampX(b.x), y: b.y + b.h + 3 }, // below bottom-left
      { x: clampX(b.x + b.w - pillW), y: b.y - pillH - 3 }, // above top-right
      { x: clampX(b.x + b.w - pillW - 3), y: b.y + 3 }, // inside top-right
      { x: clampX(b.x + 3), y: b.y + b.h - pillH - 3 }, // inside bottom-left
      { x: clampX(b.x + b.w + 4), y: clampY(b.y) }, // outside right
      { x: clampX(b.x - pillW - 4), y: clampY(b.y) }, // outside left
      { x: clampX(b.x), y: clampY(b.y - pillH - 26) }, // stepped higher
      { x: clampX(b.x), y: clampY(b.y + b.h + 26) }, // stepped lower
    ];

    let chosen: { x: number; y: number } | null = null;
    for (const c of candidates) {
      if (c.x < minX - 0.5 || c.x + pillW > maxX + 0.5 || c.y < minY - 0.5 || c.y + pillH > maxY + 0.5) {
        continue;
      }
      const box = { x: c.x, y: c.y, w: pillW, h: pillH };
      if (!placed.some((p) => rectsOverlap(box, p, 3))) {
        chosen = c;
        placed.push(box);
        break;
      }
    }

    // Fallback grid scan inside frameRect ONLY for selected box so selection always has a clean pill
    if (!chosen && b.isSelected) {
      for (let sy = minY; sy + pillH <= maxY; sy += pillH + 4) {
        for (let sx = minX; sx + pillW <= maxX; sx += 28) {
          const box = { x: sx, y: sy, w: pillW, h: pillH };
          if (!placed.some((p) => rectsOverlap(box, p, 3))) {
            chosen = { x: sx, y: sy };
            placed.push(box);
            break;
          }
        }
        if (chosen) break;
      }
    }

    if (chosen) {
      labels.push({
        id: b.id,
        text,
        x: chosen.x,
        y: chosen.y,
        width: pillW,
        height: pillH,
        color: b.color,
        isSelected: b.isSelected,
      });
    }
  }

  return { boxes, labels };
}

export interface PrivacyBadgeSpec {
  mode: "local" | "cloud";
  badge: string;
  shortBadge: string;
  detail: string;
  tone: "ok" | "warn";
}

/**
 * Strictly reflects `frame_firewall.rs`, `screen_session::cloud_on()`, and `hive_api/vision.rs`:
 * never claims `LOCAL ONLY` when cloud vision is enabled for the active source.
 */
export function resolvePrivacyBadge(params: {
  source: VisionSource;
  localOnly: boolean;
  sessionOn: boolean;
  cloudOn: boolean;
  cloudProvider: string;
  cloudKeysConfigured: boolean;
}): PrivacyBadgeSpec {
  const providerLabel = formatHumanLabel(params.cloudProvider || "nim");
  if (params.localOnly) {
    return {
      mode: "local",
      badge: "LOCAL ONLY",
      shortBadge: "LOCAL ONLY",
      detail: "Strict local mode · Cloud egress blocked",
      tone: "ok",
    };
  }
  if (params.source === "screen") {
    if (params.sessionOn && params.cloudOn) {
      return {
        mode: "cloud",
        badge: "CLOUD VLM ENABLED",
        shortBadge: "CLOUD VLM",
        detail: `Screen frames routed via ${providerLabel}`,
        tone: "warn",
      };
    }
    return {
      mode: "local",
      badge: "LOCAL ONLY",
      shortBadge: "LOCAL ONLY",
      detail: params.sessionOn
        ? "Screen cloud gate OFF · Local Ollama"
        : "Session OFF · Screen cloud blocked",
      tone: "ok",
    };
  }
  // Camera source
  if (params.cloudOn || params.cloudKeysConfigured) {
    return {
      mode: "cloud",
      badge: "CLOUD VLM ENABLED",
      shortBadge: "CLOUD VLM",
      detail: `Camera VLM cloud enabled (${providerLabel})`,
      tone: "warn",
    };
  }
  return {
    mode: "local",
    badge: "LOCAL ONLY",
    shortBadge: "LOCAL ONLY",
    detail: "Local Ollama vision only",
    tone: "ok",
  };
}

export interface StreamStatusSpec {
  badge: string;
  paneStatus: "live" | "warn" | "error" | "idle";
  stale: boolean;
}

export function computeStreamStatus(params: {
  source: VisionSource;
  paused: boolean;
  cameraOffline: boolean;
  cameraLive: boolean;
  latestSeq: number;
  lastFrameAgeMs: number | null;
  hasPartialError: boolean;
  sessionOn: boolean;
  usb2Limit: boolean;
}): StreamStatusSpec {
  if (params.source === "screen") {
    if (params.hasPartialError) {
      return { badge: "DEGRADED", paneStatus: "warn", stale: false };
    }
    return params.sessionOn
      ? { badge: "SCREEN READY", paneStatus: "live", stale: false }
      : { badge: "SESSION OFF", paneStatus: "warn", stale: false };
  }

  if (params.cameraOffline) {
    if (!params.sessionOn) {
      return { badge: "SESSION OFF", paneStatus: "warn", stale: false };
    }
    return { badge: "CAMERA OFFLINE", paneStatus: "error", stale: false };
  }
  if (params.paused) {
    return { badge: "PAUSED", paneStatus: "idle", stale: false };
  }
  const stale =
    params.lastFrameAgeMs !== null &&
    Number.isFinite(params.lastFrameAgeMs) &&
    params.lastFrameAgeMs > STALE_FRAME_MS;
  if (stale) {
    return { badge: "STALE", paneStatus: "warn", stale: true };
  }
  if (!params.cameraLive || params.latestSeq <= 0) {
    return { badge: "AWAITING STREAM", paneStatus: "warn", stale: false };
  }
  if (params.hasPartialError || params.usb2Limit) {
    return { badge: "DEGRADED", paneStatus: "warn", stale: false };
  }
  return { badge: "LIVE", paneStatus: "live", stale: false };
}


/**
 * Non-overlapping async poller with explicit cancellation.
 * Prevents slow IPC calls (such as base64 camera_frame_snapshot) from stacking
 * when a tick takes longer than `intervalMs`, and guarantees no further calls
 * after `stop()` is invoked.
 */
export function createSerialPoller(
  fn: () => Promise<void>,
  intervalMs: number,
  shouldSkip?: () => boolean
): { start: () => void; stop: () => void; isInFlight: () => boolean } {
  let timer: ReturnType<typeof setInterval> | null = null;
  let inFlight = false;
  let stopped = false;

  const tick = () => {
    if (stopped || inFlight) return;
    if (shouldSkip && shouldSkip()) return;
    inFlight = true;
    void Promise.resolve()
      .then(() => fn())
      .catch(() => {
        // Callers surface errors inside `fn`; poller only guarantees lock release.
      })
      .finally(() => {
        inFlight = false;
      });
  };

  return {
    start() {
      stopped = false;
      if (timer !== null) return;
      timer = setInterval(tick, intervalMs);
    },
    stop() {
      stopped = true;
      if (timer !== null) {
        clearInterval(timer);
        timer = null;
      }
    },
    isInFlight() {
      return inFlight;
    },
  };
}
