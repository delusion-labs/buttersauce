export type LabConnectionState =
  | "connected"
  | "standby"
  | "no_hardware"
  | "permission_denied"
  | "offline";

export type LabFrameDirection = "RX" | "TX" | "ERR" | "SYS";
export type LabDirFilter = "all" | "RX" | "TX" | "ERR";
export type LabDisplayMode = "text" | "hex";

export interface LabFrame {
  id: string;
  ts: string;
  dir: LabFrameDirection;
  port: string;
  payload: string;
}

export interface LabReading {
  id: string;
  channel: string;
  label: string;
  value: number | null;
  unit: string;
  ts: string;
  source: string;
}

export interface LabSamplePoint {
  tsMs: number;
  value: number;
}

export interface LabScanSnapshot {
  serialPorts: string[];
  usbDevices: string[];
  warnings: string[];
  protocol: string | null;
  readings: LabReading[];
  samples: LabSamplePoint[];
  frames: LabFrame[];
  latestTs: string | null;
  permissionError: string | null;
}

export interface LabTimestamp {
  short: string;
  timeOnly: string;
  age: string;
  stale: boolean;
  epochMs: number;
}

export interface LabPlotGeometry {
  polyline: string;
  min: number;
  max: number;
  latest: number;
  count: number;
}

export interface LabKpis {
  portCount: number;
  usbCount: number;
  totalFrames: number;
  visibleFrames: number;
  rxCount: number;
  txCount: number;
  errCount: number;
  latestAge: string;
  stale: boolean;
}

export type LabErrorKind = "permission_denied" | "busy" | "offline" | "partial";

const STALE_MS = 15 * 60 * 1000;

export function formatPortBasename(port: string | null | undefined): string {
  if (!port || typeof port !== "string") return "—";
  const trimmed = port.trim();
  if (!trimmed) return "—";
  const parts = trimmed.split("/");
  return parts[parts.length - 1] || trimmed;
}

const KNOWN_LABELS: Record<string, string> = {
  uart_serial: "UART Serial",
  obd_ii: "OBD-II CAN",
  obd2: "OBD-II CAN",
  coolant_temp_c: "Coolant Temp",
  engine_rpm: "Engine RPM",
  battery_v: "Battery Voltage",
  vbus_mv: "USB Bus Voltage",
  bus_current_ma: "Bus Current",
  mcu_temp_c: "MCU Die Temp",
  intake_kpa: "Intake Pressure",
  throttle_pct: "Throttle Pos",
};

export function formatLabLabel(raw: string | null | undefined): string {
  if (!raw || typeof raw !== "string") return "—";
  const trimmed = raw.trim();
  if (!trimmed) return "—";
  const lower = trimmed.toLowerCase();
  if (KNOWN_LABELS[lower]) return KNOWN_LABELS[lower];
  return trimmed
    .replace(/[_-]+/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .split(" ")
    .map((w) => (w ? w[0].toUpperCase() + w.slice(1) : ""))
    .join(" ");
}

export function formatLabTimestamp(
  raw: string | number | null | undefined,
  nowMs: number = Date.now()
): LabTimestamp {
  if (raw == null || raw === "") {
    return { short: "—", timeOnly: "—", age: "—", stale: false, epochMs: 0 };
  }
  let ms = 0;
  if (typeof raw === "number" && Number.isFinite(raw)) {
    ms = raw < 1e12 ? raw * 1000 : raw;
  } else if (typeof raw === "string") {
    const n = Number(raw);
    if (Number.isFinite(n) && raw.trim() !== "") {
      ms = n < 1e12 ? n * 1000 : n;
    } else {
      const p = Date.parse(raw);
      ms = Number.isFinite(p) ? p : 0;
    }
  }
  if (!ms) {
    return { short: "—", timeOnly: "—", age: "—", stale: false, epochMs: 0 };
  }
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  const timeOnly = `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  const short = `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(
    d.getHours()
  )}:${pad(d.getMinutes())}`;
  const diffMs = Math.max(0, nowMs - ms);
  const diffSec = Math.floor(diffMs / 1000);
  let age: string;
  if (diffSec < 60) age = `${diffSec}s ago`;
  else if (diffSec < 3600) age = `${Math.floor(diffSec / 60)}m ago`;
  else if (diffSec < 86400) age = `${Math.floor(diffSec / 3600)}h ago`;
  else age = `${Math.floor(diffSec / 86400)}d ago`;
  return { short, timeOnly, age, stale: diffMs > STALE_MS, epochMs: ms };
}

/** Deterministic hex + printable ASCII representation for serial frame payloads. */
export function formatHexPayload(payload: string): string {
  const encoder = new TextEncoder();
  const bytes = encoder.encode(payload);
  if (bytes.length === 0) return "00  |.|";
  const hex = Array.from(bytes)
    .map((b) => b.toString(16).toUpperCase().padStart(2, "0"))
    .join(" ");
  const ascii = Array.from(bytes)
    .map((b) => (b >= 32 && b <= 126 ? String.fromCharCode(b) : "."))
    .join("");
  return `${hex}  |${ascii}|`;
}

export function classifyLabError(raw: unknown): {
  kind: LabErrorKind;
  summary: string;
  detail: string;
} {
  const detail = String(raw ?? "").trim() || "Unknown hardware backend error";
  if (/EACCES|Permission denied|os error 13|dialout/i.test(detail)) {
    return {
      kind: "permission_denied",
      summary:
        "Serial device permission denied (EACCES). Add your user to the Linux dialout group or configure udev rules.",
      detail,
    };
  }
  if (/EBUSY|Device or resource busy|os error 16/i.test(detail)) {
    return {
      kind: "busy",
      summary: "Serial port is currently busy (held by another process).",
      detail,
    };
  }
  if (/Connection refused|ECONNREFUSED|connect timed out|transport|HTTP 503|unreachable/i.test(detail)) {
    return {
      kind: "offline",
      summary: "Cannot connect to local Hive lab bench service.",
      detail,
    };
  }
  return {
    kind: "partial",
    summary: detail.replace(/^Error:\s*/i, ""),
    detail,
  };
}

export function parseLabScanPayload(payload: unknown): LabScanSnapshot {
  const obj = (payload && typeof payload === "object" ? payload : {}) as Record<string, unknown>;
  const serialPorts = Array.isArray(obj.serial_ports)
    ? obj.serial_ports.map(String).filter((s) => s.trim().length > 0)
    : Array.isArray(obj.ports)
      ? obj.ports.map(String).filter((s) => s.trim().length > 0)
      : [];
  const usbDevices = Array.isArray(obj.usb_devices)
    ? obj.usb_devices.map(String).filter((s) => s.trim().length > 0)
    : [];
  const warnings = Array.isArray(obj.warnings)
    ? obj.warnings.map(String).filter((s) => s.trim().length > 0)
    : [];
  const protocol =
    typeof obj.protocol === "string" && obj.protocol.trim() ? obj.protocol.trim() : null;
  const permissionError =
    typeof obj.permission_error === "string" && obj.permission_error.trim()
      ? obj.permission_error.trim()
      : null;

  const readings: LabReading[] = [];
  if (Array.isArray(obj.readings)) {
    for (let i = 0; i < obj.readings.length; i++) {
      const r = obj.readings[i];
      if (!r || typeof r !== "object") continue;
      const ro = r as Record<string, unknown>;
      const ch = String(ro.channel ?? ro.key ?? `ch_${i + 1}`);
      const val = typeof ro.value === "number" && Number.isFinite(ro.value) ? ro.value : null;
      readings.push({
        id: String(ro.id ?? `${ch}-${i}`),
        channel: ch,
        label:
          typeof ro.label === "string" && ro.label.trim() ? ro.label.trim() : formatLabLabel(ch),
        value: val,
        unit: typeof ro.unit === "string" ? ro.unit.trim() : "",
        ts: typeof ro.ts === "string" ? ro.ts : "",
        source: typeof ro.source === "string" ? ro.source : "",
      });
    }
  }

  const samples: LabSamplePoint[] = [];
  if (Array.isArray(obj.samples)) {
    for (const s of obj.samples) {
      if (!s || typeof s !== "object") continue;
      const so = s as Record<string, unknown>;
      const val = typeof so.value === "number" && Number.isFinite(so.value) ? so.value : null;
      const tsRaw = so.ts_ms ?? so.ts;
      const tsMs =
        typeof tsRaw === "number" && Number.isFinite(tsRaw)
          ? tsRaw
          : typeof tsRaw === "string"
            ? Date.parse(tsRaw)
            : NaN;
      if (val != null && Number.isFinite(tsMs)) {
        samples.push({ tsMs, value: val });
      }
    }
    samples.sort((a, b) => a.tsMs - b.tsMs);
  }

  const frames: LabFrame[] = [];
  if (Array.isArray(obj.frames)) {
    for (let i = 0; i < obj.frames.length; i++) {
      const f = obj.frames[i];
      if (!f || typeof f !== "object") continue;
      const fo = f as Record<string, unknown>;
      const dirRaw = String(fo.dir ?? "RX").toUpperCase();
      const dir: LabFrameDirection =
        dirRaw === "TX" || dirRaw === "ERR" || dirRaw === "SYS" ? dirRaw : "RX";
      frames.push({
        id: String(fo.id ?? `frame-${i}`),
        ts: typeof fo.ts === "string" ? fo.ts : "",
        dir,
        port: typeof fo.port === "string" ? fo.port : serialPorts[0] ?? "",
        payload: String(fo.payload ?? fo.text ?? ""),
      });
    }
  }

  const latestTs =
    typeof obj.latest_ts === "string" && obj.latest_ts.trim()
      ? obj.latest_ts.trim()
      : readings[0]?.ts || frames[frames.length - 1]?.ts || null;

  return {
    serialPorts,
    usbDevices,
    warnings,
    protocol,
    readings,
    samples,
    frames,
    latestTs,
    permissionError,
  };
}

/** Zero-NaN SVG polyline scaling for real numeric telemetry samples. */
export function scalePlotPoints(
  samples: LabSamplePoint[],
  width: number,
  height: number,
  pad = 14
): LabPlotGeometry | null {
  const valid = samples.filter((s) => Number.isFinite(s.tsMs) && Number.isFinite(s.value));
  if (valid.length === 0 || width <= pad * 2 || height <= pad * 2) return null;

  let min = valid[0].value;
  let max = valid[0].value;
  for (const p of valid) {
    if (p.value < min) min = p.value;
    if (p.value > max) max = p.value;
  }
  const spanY = max - min;
  const usableW = width - pad * 2;
  const usableH = height - pad * 2;

  const coords = valid.map((p, idx) => {
    const x =
      valid.length === 1
        ? pad + usableW / 2
        : pad + (idx / (valid.length - 1)) * usableW;
    const normY = spanY < 1e-9 ? 0.5 : (p.value - min) / spanY;
    const y = pad + (1 - normY) * usableH;
    return `${x.toFixed(1)},${y.toFixed(1)}`;
  });

  return {
    polyline: coords.join(" "),
    min,
    max,
    latest: valid[valid.length - 1].value,
    count: valid.length,
  };
}

export function filterLabFrames(
  frames: LabFrame[],
  query: string,
  dirFilter: LabDirFilter
): LabFrame[] {
  const q = query.trim().toLowerCase();
  return frames.filter((f) => {
    if (dirFilter !== "all" && f.dir !== dirFilter) return false;
    if (!q) return true;
    return (
      f.payload.toLowerCase().includes(q) ||
      f.port.toLowerCase().includes(q) ||
      f.dir.toLowerCase().includes(q)
    );
  });
}

export function computeLabKpis(
  serialPorts: string[],
  usbDevices: string[],
  frames: LabFrame[],
  visibleFrames: LabFrame[],
  latestTs: string | null,
  nowMs: number = Date.now()
): LabKpis {
  let rxCount = 0;
  let txCount = 0;
  let errCount = 0;
  for (const f of frames) {
    if (f.dir === "RX") rxCount += 1;
    else if (f.dir === "TX") txCount += 1;
    else if (f.dir === "ERR") errCount += 1;
  }
  const tm = formatLabTimestamp(latestTs, nowMs);
  return {
    portCount: serialPorts.length,
    usbCount: usbDevices.length,
    totalFrames: frames.length,
    visibleFrames: visibleFrames.length,
    rxCount,
    txCount,
    errCount,
    latestAge: tm.age,
    stale: tm.stale,
  };
}
