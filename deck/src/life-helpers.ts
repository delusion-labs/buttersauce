export type LifeTab =
  | "alerts"
  | "assets"
  | "inventory"
  | "telemetry"
  | "documents"
  | "manuals"
  | "domotics"
  | "agenda";
export type AlertSeverity = "critical" | "warning" | "info";
export type SortDir = "asc" | "desc";

export interface LifeAlert {
  id: string;
  domain: string;
  severity: AlertSeverity;
  rawSeverity: string;
  title: string;
  body: string;
  due_on: string | null;
  asset_id: string | null;
  pushed: boolean;
  created_at: string;
}

export interface LifeAsset {
  id: string;
  domain: string;
  name: string;
  kind: string;
  location: string;
  serial: string;
  installed_on: string | null;
  next_service_on: string | null;
  interval_days: number | null;
  notes: string;
  meta: Record<string, unknown>;
  updated_at: string;
}

export interface LifeInventoryItem {
  id: string;
  domain: string;
  sku: string;
  name: string;
  qty: number;
  unit: string;
  min_qty: number | null;
  location: string;
  barcode: string;
  meta: Record<string, unknown>;
  updated_at: string;
}

export interface LifeTelemetryItem {
  id: string;
  domain: string;
  source: string;
  metric: string;
  value: number | null;
  unit: string;
  detail: Record<string, unknown>;
  at: string;
}

export interface LifeDocument {
  id: string;
  domain: string;
  asset_id: string | null;
  kind: string;
  title: string;
  path: string;
  extracted: Record<string, unknown>;
  due_on: string | null;
  created_at: string;
}

export interface LifeAgendaItem {
  id: string;
  kind: string;
  title: string;
  notes: string;
  due_at: string | null;
  repeat: string;
  condition: string | null;
  status: string;
  created_at: string;
  last_fired_at: string | null;
}

export interface LifeSnapshotData {
  alerts: LifeAlert[];
  assets: LifeAsset[];
  inventory: LifeInventoryItem[];
  telemetry: LifeTelemetryItem[];
  documents: LifeDocument[];
}

export interface LifeKpiSummary {
  alertsTotal: number;
  alertsCritical: number;
  alertsWarning: number;
  alertsInfo: number;
  alertsUnacked: number;
  assetsTotal: number;
  inventoryTotal: number;
  inventoryLowStock: number;
  inventoryHasThresholds: boolean;
  telemetryTotal: number;
  telemetryLatestIso: string | null;
  telemetryStale: boolean;
  documentsTotal: number;
  agendaActive: number;
  agendaCompleted: number;
}

export type SelectedLifeRecord =
  | { tab: "alerts"; item: LifeAlert }
  | { tab: "assets"; item: LifeAsset }
  | { tab: "inventory"; item: LifeInventoryItem }
  | { tab: "telemetry"; item: LifeTelemetryItem }
  | { tab: "documents"; item: LifeDocument }
  | { tab: "agenda"; item: LifeAgendaItem };

function asRecord(v: unknown): Record<string, unknown> {
  return v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : {};
}

function asOptString(v: unknown): string | null {
  if (typeof v !== "string") return null;
  const t = v.trim();
  return t ? t : null;
}

function asFiniteOpt(v: unknown): number | null {
  if (typeof v === "number" && Number.isFinite(v)) return v;
  if (typeof v === "string" && v.trim() !== "") {
    const n = Number(v);
    if (Number.isFinite(n)) return n;
  }
  return null;
}

export function normalizeSeverity(raw: unknown): AlertSeverity {
  const s = String(raw ?? "").trim().toLowerCase();
  if (s === "critical" || s === "crit" || s === "error" || s === "high" || s === "urgent") {
    return "critical";
  }
  if (s === "warning" || s === "warn" || s === "medium" || s === "due") {
    return "warning";
  }
  return "info";
}

export function parseLifeSnapshot(raw: unknown): LifeSnapshotData {
  const obj = asRecord(raw);

  const alerts: LifeAlert[] = Array.isArray(obj.alerts)
    ? obj.alerts
        .map((r) => {
          const m = asRecord(r);
          const id = String(m.id ?? "").trim();
          if (!id) return null;
          const rawSeverity = String(m.severity ?? "info").trim();
          return {
            id,
            domain: String(m.domain ?? "home").trim() || "home",
            severity: normalizeSeverity(rawSeverity),
            rawSeverity,
            title: String(m.title ?? id).trim() || id,
            body: String(m.body ?? "").trim(),
            due_on: asOptString(m.due_on),
            asset_id: asOptString(m.asset_id),
            pushed: Boolean(m.pushed),
            created_at: String(m.created_at ?? "").trim(),
          };
        })
        .filter((x): x is LifeAlert => x !== null)
    : [];

  const assets: LifeAsset[] = Array.isArray(obj.assets)
    ? obj.assets
        .map((r) => {
          const m = asRecord(r);
          const id = String(m.id ?? "").trim();
          if (!id) return null;
          return {
            id,
            domain: String(m.domain ?? "home").trim() || "home",
            name: String(m.name ?? id).trim() || id,
            kind: String(m.kind ?? "equipment").trim() || "equipment",
            location: String(m.location ?? "").trim(),
            serial: String(m.serial ?? "").trim(),
            installed_on: asOptString(m.installed_on),
            next_service_on: asOptString(m.next_service_on),
            interval_days: asFiniteOpt(m.interval_days),
            notes: String(m.notes ?? "").trim(),
            meta: asRecord(m.meta),
            updated_at: String(m.updated_at ?? "").trim(),
          };
        })
        .filter((x): x is LifeAsset => x !== null)
    : [];

  const inventory: LifeInventoryItem[] = Array.isArray(obj.inventory)
    ? obj.inventory
        .map((r) => {
          const m = asRecord(r);
          const id = String(m.id ?? "").trim();
          if (!id) return null;
          const meta = asRecord(m.meta);
          const minQty = asFiniteOpt(m.min_qty ?? meta.min_qty);
          return {
            id,
            domain: String(m.domain ?? "home").trim() || "home",
            sku: String(m.sku ?? meta.sku ?? "").trim(),
            name: String(m.name ?? id).trim() || id,
            qty: asFiniteOpt(m.qty) ?? 0,
            unit: String(m.unit ?? meta.unit ?? "ea").trim() || "ea",
            min_qty: minQty !== null && minQty > 0 ? minQty : null,
            location: String(m.location ?? "").trim(),
            barcode: String(m.barcode ?? "").trim(),
            meta,
            updated_at: String(m.updated_at ?? "").trim(),
          };
        })
        .filter((x): x is LifeInventoryItem => x !== null)
    : [];

  const telemetry: LifeTelemetryItem[] = Array.isArray(obj.telemetry)
    ? obj.telemetry
        .map((r) => {
          const m = asRecord(r);
          const id = String(m.id ?? "").trim();
          if (!id) return null;
          return {
            id,
            domain: String(m.domain ?? "home").trim() || "home",
            source: String(m.source ?? "sensor").trim() || "sensor",
            metric: String(m.metric ?? "reading").trim() || "reading",
            value: asFiniteOpt(m.value),
            unit: String(m.unit ?? "").trim(),
            detail: asRecord(m.detail),
            at: String(m.at ?? "").trim(),
          };
        })
        .filter((x): x is LifeTelemetryItem => x !== null)
    : [];

  const documents: LifeDocument[] = Array.isArray(obj.documents)
    ? obj.documents
        .map((r) => {
          const m = asRecord(r);
          const id = String(m.id ?? "").trim();
          if (!id) return null;
          return {
            id,
            domain: String(m.domain ?? "home").trim() || "home",
            asset_id: asOptString(m.asset_id),
            kind: String(m.kind ?? "document").trim() || "document",
            title: String(m.title ?? id).trim() || id,
            path: String(m.path ?? "").trim(),
            extracted: asRecord(m.extracted),
            due_on: asOptString(m.due_on),
            created_at: String(m.created_at ?? "").trim(),
          };
        })
        .filter((x): x is LifeDocument => x !== null)
    : [];

  return { alerts, assets, inventory, telemetry, documents };
}

export function parseAgendaItems(raw: unknown): LifeAgendaItem[] {
  const obj = asRecord(raw);
  const arr = Array.isArray(obj.items) ? obj.items : Array.isArray(raw) ? raw : [];
  return arr
    .map((r) => {
      const m = asRecord(r);
      const id = String(m.id ?? "").trim();
      if (!id) return null;
      return {
        id,
        kind: String(m.kind ?? "task").trim() || "task",
        title: String(m.title ?? id).trim() || id,
        notes: String(m.notes ?? "").trim(),
        due_at: asOptString(m.due_at),
        repeat: String(m.repeat ?? "none").trim() || "none",
        condition: asOptString(m.condition),
        status: String(m.status ?? "active").trim() || "active",
        created_at: String(m.created_at ?? "").trim(),
        last_fired_at: asOptString(m.last_fired_at),
      };
    })
    .filter((x): x is LifeAgendaItem => x !== null);
}

export function isInventoryLowStock(item: LifeInventoryItem): boolean {
  return item.min_qty !== null && Number.isFinite(item.min_qty) && item.qty <= item.min_qty;
}

export function isTelemetryStale(
  latestIso: string | null | undefined,
  nowMs = Date.now(),
  staleAfterSecs = 900
): boolean {
  if (!latestIso) return false;
  const parsed = Date.parse(latestIso);
  if (!Number.isFinite(parsed)) return false;
  return (nowMs - parsed) / 1000 >= staleAfterSecs;
}

export function computeLifeKpis(
  snapshot: LifeSnapshotData,
  agenda: LifeAgendaItem[],
  nowMs = Date.now()
): LifeKpiSummary {
  let alertsCritical = 0;
  let alertsWarning = 0;
  let alertsInfo = 0;
  let alertsUnacked = 0;
  for (const a of snapshot.alerts) {
    if (a.severity === "critical") alertsCritical += 1;
    else if (a.severity === "warning") alertsWarning += 1;
    else alertsInfo += 1;
    if (!a.pushed) alertsUnacked += 1;
  }

  let inventoryLowStock = 0;
  let inventoryHasThresholds = false;
  for (const it of snapshot.inventory) {
    if (it.min_qty !== null) inventoryHasThresholds = true;
    if (isInventoryLowStock(it)) inventoryLowStock += 1;
  }

  let telemetryLatestIso: string | null = null;
  let latestMs = -1;
  for (const t of snapshot.telemetry) {
    const ms = Date.parse(t.at);
    if (Number.isFinite(ms) && ms > latestMs) {
      latestMs = ms;
      telemetryLatestIso = t.at;
    }
  }

  let agendaActive = 0;
  let agendaCompleted = 0;
  for (const ag of agenda) {
    if (ag.status.toLowerCase() === "completed") agendaCompleted += 1;
    else agendaActive += 1;
  }

  return {
    alertsTotal: snapshot.alerts.length,
    alertsCritical,
    alertsWarning,
    alertsInfo,
    alertsUnacked,
    assetsTotal: snapshot.assets.length,
    inventoryTotal: snapshot.inventory.length,
    inventoryLowStock,
    inventoryHasThresholds,
    telemetryTotal: snapshot.telemetry.length,
    telemetryLatestIso,
    telemetryStale: isTelemetryStale(telemetryLatestIso, nowMs),
    documentsTotal: snapshot.documents.length,
    agendaActive,
    agendaCompleted,
  };
}

function titleWords(raw: string): string {
  return raw
    .replace(/[_.-]+/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .replace(/\b\w/g, (ch) => ch.toUpperCase());
}

export function formatLifeLabel(raw: string | null | undefined, fallback = "—"): string {
  const s = String(raw ?? "").trim();
  if (!s) return fallback;
  const low = s.toLowerCase();
  const known: Record<string, string> = {
    home: "Home",
    auto: "Auto",
    lab: "Lab",
    fleet: "Fleet",
    critical: "Critical",
    warning: "Warning",
    info: "Info",
    storage: "Storage",
    hvac: "HVAC",
    vehicle: "Vehicle",
    network: "Network",
    power: "Power",
    equipment: "Equipment",
    warranty: "Warranty",
    invoice: "Invoice",
    manual: "Manual",
    bill: "Bill",
    document: "Document",
    agenda: "Agenda",
    reminder: "Reminder",
    task: "Task",
    alert: "Threshold Alert",
    active: "Active",
    completed: "Completed",
    fired: "Fired",
    none: "One-time",
    daily: "Daily",
    weekly: "Weekly",
    smart_temp_c: "SMART Temp",
    wear_pct: "Wear Level",
    spare_pct: "Spare Capacity",
    power_w: "Power Draw",
    battery_v: "Battery Voltage",
    coolant_c: "Coolant Temp",
    humidity_pct: "Humidity",
    temp_c: "Temperature",
    uptime_s: "Uptime",
  };
  if (known[low]) return known[low];
  if (low.startsWith("alert-")) {
    return titleWords(s.slice("alert-".length));
  }
  return titleWords(s);
}

export function formatTelemetryValue(value: number | null, unit: string): string {
  if (value === null || !Number.isFinite(value)) return "—";
  const rounded = Number.isInteger(value) ? String(value) : value.toFixed(1);
  const u = unit.trim();
  if (!u) return rounded;
  if (u === "C" || u === "degC") return `${rounded} °C`;
  if (u === "%" || u === "pct") return `${rounded}%`;
  return `${rounded} ${u}`;
}

export function formatLifeTimestamp(
  iso: string | null | undefined,
  nowMs = Date.now()
): { short: string; full: string; age: string } {
  const s = String(iso ?? "").trim();
  if (!s) return { short: "—", full: "—", age: "—" };
  const ms = Date.parse(s);
  if (!Number.isFinite(ms)) return { short: s.slice(0, 16), full: s, age: "—" };
  const d = new Date(ms);
  const datePart = d.toISOString().slice(0, 10);
  const clock = d.toLocaleTimeString("en-GB", { hour12: false });
  const diffSec = Math.round((nowMs - ms) / 1000);
  let age: string;
  if (diffSec < 0) {
    const ahead = Math.abs(diffSec);
    if (ahead < 3600) age = `in ${Math.max(1, Math.round(ahead / 60))}m`;
    else if (ahead < 86_400) age = `in ${Math.round(ahead / 3600)}h`;
    else age = `in ${Math.round(ahead / 86_400)}d`;
  } else if (diffSec < 60) {
    age = `${diffSec}s ago`;
  } else if (diffSec < 3600) {
    age = `${Math.floor(diffSec / 60)}m ago`;
  } else if (diffSec < 86_400) {
    age = `${Math.floor(diffSec / 3600)}h ago`;
  } else {
    age = `${Math.floor(diffSec / 86_400)}d ago`;
  }
  return { short: `${datePart} ${clock.slice(0, 5)}`, full: `${datePart} ${clock}`, age };
}

export function validateAddRecord(
  kind: "agenda" | "asset" | "inventory",
  fields: { title: string; qty?: string; minQty?: string; intervalDays?: string }
): string | null {
  if (!fields.title.trim()) {
    return kind === "agenda" ? "Title is required." : "Name is required.";
  }
  if (kind === "inventory") {
    const q = Number(fields.qty ?? "");
    if (!Number.isFinite(q) || q < 0) {
      return "Quantity must be a non-negative number.";
    }
    if (fields.minQty !== undefined && fields.minQty.trim() !== "") {
      const mq = Number(fields.minQty);
      if (!Number.isFinite(mq) || mq < 0) {
        return "Minimum threshold must be a non-negative number.";
      }
    }
  }
  if (kind === "asset" && fields.intervalDays !== undefined && fields.intervalDays.trim() !== "") {
    const d = Number(fields.intervalDays);
    if (!Number.isInteger(d) || d <= 0) {
      return "Service interval must be a positive whole number of days.";
    }
  }
  return null;
}

export function sanitizeLifeError(err: unknown): { summary: string; detail: string } {
  const raw = String(err ?? "Unknown error").trim();
  const detail = raw || "Unknown error";
  const httpMatch = raw.match(/HTTP\s+(\d{3})(?::\s*(.*))?/i);
  if (httpMatch) {
    const code = httpMatch[1];
    let msg = (httpMatch[2] || "").trim();
    msg = msg.replace(new RegExp(`\\s*\\(${code}\\)\\s*$`), "").trim();
    if (msg) msg = msg.charAt(0).toUpperCase() + msg.slice(1);
    const shortMsg = msg.length > 88 ? `${msg.slice(0, 85)}…` : msg;
    return {
      summary: shortMsg
        ? shortMsg.includes(`HTTP ${code}`)
          ? shortMsg
          : `${shortMsg} (HTTP ${code})`
        : `Backend returned HTTP ${code}`,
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

