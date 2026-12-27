export interface ModelCallItem {
  turn_id: string;
  ts: string;
  role: string;
  provider: string;
  model: string;
  family: string;
  purpose: string;
  ok: boolean;
  error: string;
  duration_ms: number;
  ttft_ms: number;
  prompt_tokens: number;
  completion_tokens: number;
  reasoning_tokens: number;
}

export interface ToolCallItem {
  turn_id: string;
  ts: string;
  step: number;
  attempt: number;
  tool_name: string;
  args_hash: string;
  ok: boolean;
  error: string;
  duration_ms: number;
}

export interface TurnTraceItem {
  turn_id: string;
  ts: string;
  source: string;
  input_text: string;
  task_class: string;
  route: string;
  fast_path: boolean;
  role_model: string;
  family: string;
  verifier_type: string;
  verifier_passed: boolean;
  escalated: boolean;
  cost_usd: number;
  elapsed_ms: number;
  speech: string;
  model_calls: ModelCallItem[];
  tool_calls: ToolCallItem[];
}

export type TurnStatusFilter = "all" | "succeeded" | "failed" | "tools";
export type ActivitySortKey = "ts" | "status" | "route" | "model" | "tools" | "elapsed_ms";
export type SortDir = "asc" | "desc";

export interface LatencyBreakdown {
  wallMs: number | null;
  modelMs: number;
  toolMs: number;
  overheadMs: number | null;
  modelPct: number;
  toolPct: number;
  overheadPct: number;
  hasSubCalls: boolean;
}

export interface ActivityStats {
  totalTurns: number;
  visibleTurns: number;
  succeededCount: number;
  failedCount: number;
  visibleSucceededCount: number;
  visibleFailedCount: number;
  toolTurnsCount: number;
  toolCallsOk: number;
  toolCallsFailed: number;
  medianLatencyMs: number | null;
  p95LatencyMs: number | null;
}

function asFiniteNumber(v: unknown, fallback = 0): number {
  if (typeof v === "number" && Number.isFinite(v)) return v;
  if (typeof v === "string" && v.trim() !== "") {
    const n = Number(v);
    if (Number.isFinite(n)) return n;
  }
  return fallback;
}

export function parseModelCall(raw: unknown): ModelCallItem | null {
  if (!raw || typeof raw !== "object") return null;
  const r = raw as Record<string, unknown>;
  return {
    turn_id: String(r.turn_id ?? ""),
    ts: String(r.ts ?? ""),
    role: String(r.role ?? ""),
    provider: String(r.provider ?? ""),
    model: String(r.model ?? ""),
    family: String(r.family ?? ""),
    purpose: String(r.purpose ?? ""),
    ok: r.ok !== false && r.ok !== 0,
    error: String(r.error ?? ""),
    duration_ms: Math.max(0, Math.round(asFiniteNumber(r.duration_ms, 0))),
    ttft_ms: Math.max(0, Math.round(asFiniteNumber(r.ttft_ms, 0))),
    prompt_tokens: Math.max(0, Math.round(asFiniteNumber(r.prompt_tokens, 0))),
    completion_tokens: Math.max(0, Math.round(asFiniteNumber(r.completion_tokens, 0))),
    reasoning_tokens: Math.max(0, Math.round(asFiniteNumber(r.reasoning_tokens, 0))),
  };
}

export function parseToolCall(raw: unknown): ToolCallItem | null {
  if (!raw || typeof raw !== "object") return null;
  const r = raw as Record<string, unknown>;
  return {
    turn_id: String(r.turn_id ?? ""),
    ts: String(r.ts ?? ""),
    step: Math.max(0, Math.round(asFiniteNumber(r.step, 0))),
    attempt: Math.max(1, Math.round(asFiniteNumber(r.attempt, 1))),
    tool_name: String(r.tool_name ?? "tool"),
    args_hash: String(r.args_hash ?? ""),
    ok: r.ok !== false && r.ok !== 0,
    error: String(r.error ?? ""),
    duration_ms: Math.max(0, Math.round(asFiniteNumber(r.duration_ms, 0))),
  };
}

export function parseTurnTraceRecord(raw: unknown): TurnTraceItem | null {
  if (!raw || typeof raw !== "object") return null;
  const r = raw as Record<string, unknown>;
  const turnId = String(r.turn_id ?? "").trim();
  if (!turnId) return null;
  const rawModels = Array.isArray(r.model_calls) ? r.model_calls : [];
  const rawTools = Array.isArray(r.tool_calls) ? r.tool_calls : [];
  return {
    turn_id: turnId,
    ts: String(r.ts ?? ""),
    source: String(r.source ?? ""),
    input_text: String(r.input_text ?? ""),
    task_class: String(r.task_class ?? ""),
    route: String(r.route ?? ""),
    fast_path: Boolean(r.fast_path),
    role_model: String(r.role_model ?? ""),
    family: String(r.family ?? ""),
    verifier_type: String(r.verifier_type ?? ""),
    verifier_passed: r.verifier_passed !== false && r.verifier_passed !== 0,
    escalated: Boolean(r.escalated),
    cost_usd: Math.max(0, asFiniteNumber(r.cost_usd, 0)),
    elapsed_ms: Math.max(0, Math.round(asFiniteNumber(r.elapsed_ms, 0))),
    speech: String(r.speech ?? ""),
    model_calls: rawModels
      .map(parseModelCall)
      .filter((x): x is ModelCallItem => x !== null),
    tool_calls: rawTools
      .map(parseToolCall)
      .filter((x): x is ToolCallItem => x !== null),
  };
}

export function parseTurnTraceRecords(raw: unknown): TurnTraceItem[] {
  if (!Array.isArray(raw)) return [];
  return raw
    .map(parseTurnTraceRecord)
    .filter((x): x is TurnTraceItem => x !== null);
}

export function classifyTurnStatus(turn: TurnTraceItem): "succeeded" | "failed" {
  const routeLow = turn.route.trim().toLowerCase();
  const verLow = turn.verifier_type.trim().toLowerCase();
  if (!turn.verifier_passed || routeLow === "turn_error" || verLow === "turn_error" || verLow === "fail") {
    return "failed";
  }
  return "succeeded";
}

export function countFailedModelAttempts(turn: TurnTraceItem): number {
  return turn.model_calls.filter((m) => !m.ok).length;
}

export function hasToolActivity(turn: TurnTraceItem): boolean {
  return turn.tool_calls.length > 0 || turn.route.toLowerCase().includes("tool");
}

export function computeLatencyBreakdown(turn: TurnTraceItem): LatencyBreakdown {
  const wallMs = Number.isFinite(turn.elapsed_ms) && turn.elapsed_ms >= 0 ? turn.elapsed_ms : null;
  const modelMs = turn.model_calls.reduce((sum, c) => sum + Math.max(0, c.duration_ms), 0);
  const toolMs = turn.tool_calls.reduce((sum, c) => sum + Math.max(0, c.duration_ms), 0);
  const hasSubCalls = turn.model_calls.length > 0 || turn.tool_calls.length > 0;
  const overheadMs =
    wallMs !== null && hasSubCalls ? Math.max(0, wallMs - modelMs - toolMs) : null;

  const denom = Math.max(1, wallMs ?? 0, modelMs + toolMs);
  const modelPct = hasSubCalls ? Math.min(100, (modelMs / denom) * 100) : 0;
  const toolPct = hasSubCalls ? Math.min(100 - modelPct, (toolMs / denom) * 100) : 0;
  const overheadPct =
    hasSubCalls && overheadMs !== null ? Math.max(0, Math.min(100 - modelPct - toolPct, (overheadMs / denom) * 100)) : 0;

  return {
    wallMs,
    modelMs,
    toolMs,
    overheadMs,
    modelPct: Number(modelPct.toFixed(1)),
    toolPct: Number(toolPct.toFixed(1)),
    overheadPct: Number(overheadPct.toFixed(1)),
    hasSubCalls,
  };
}

function percentile(sorted: number[], p: number): number | null {
  if (sorted.length === 0) return null;
  if (sorted.length === 1) return sorted[0];
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil(p * sorted.length) - 1));
  return sorted[idx];
}

export function computeActivityStats(
  allTurns: TurnTraceItem[],
  visibleTurns: TurnTraceItem[]
): ActivityStats {
  let succeededCount = 0;
  let failedCount = 0;
  let visibleSucceededCount = 0;
  let visibleFailedCount = 0;
  let toolTurnsCount = 0;
  let toolCallsOk = 0;
  let toolCallsFailed = 0;
  const latencies: number[] = [];

  for (const t of allTurns) {
    if (classifyTurnStatus(t) === "failed") failedCount += 1;
    else succeededCount += 1;
    if (hasToolActivity(t)) toolTurnsCount += 1;
  }

  for (const t of visibleTurns) {
    if (classifyTurnStatus(t) === "failed") visibleFailedCount += 1;
    else visibleSucceededCount += 1;
    for (const tc of t.tool_calls) {
      if (tc.ok) toolCallsOk += 1;
      else toolCallsFailed += 1;
    }
    if (Number.isFinite(t.elapsed_ms) && t.elapsed_ms > 0) {
      latencies.push(t.elapsed_ms);
    }
  }

  latencies.sort((a, b) => a - b);
  return {
    totalTurns: allTurns.length,
    visibleTurns: visibleTurns.length,
    succeededCount,
    failedCount,
    visibleSucceededCount,
    visibleFailedCount,
    toolTurnsCount,
    toolCallsOk,
    toolCallsFailed,
    medianLatencyMs: percentile(latencies, 0.5),
    p95LatencyMs: percentile(latencies, 0.95),
  };
}

function titleWords(raw: string): string {
  return raw
    .replace(/[_-]+/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .replace(/\b\w/g, (ch) => ch.toUpperCase());
}

export function formatActivityLabel(raw: string | null | undefined, fallback = "—"): string {
  const s = String(raw ?? "").trim();
  if (!s) return fallback;
  const low = s.toLowerCase();

  if (low.startsWith("native_tools:")) {
    const toolPart = s.slice("native_tools:".length).trim();
    const tools = toolPart
      .split(",")
      .map((t) => formatToolDisplayName(t))
      .filter(Boolean);
    return tools.length > 0 ? `Tools · ${tools.join(", ")}` : "Native Tools";
  }
  if (low.startsWith("hive:")) {
    const rest = s.slice("hive:".length).trim();
    return `Hive · ${titleWords(rest)}`;
  }

  const known: Record<string, string> = {
    plain_direct: "Plain Direct",
    tool_grounded: "Tool Grounded",
    turn_error: "Turn Error",
    worker_tool_step: "Tool Step",
    worker_strong: "Strong Worker",
    worker_fast: "Fast Worker",
    fast_voice: "Fast Voice",
    fast_path: "Fast Path",
    arithmetic: "Arithmetic",
    verified: "Verified",
    unverified: "Unverified",
    fail: "Failed",
    failed: "Failed",
    api: "API",
    voice: "Voice",
    dock: "Dock",
    mic: "Microphone",
    mobile: "Mobile",
    tool_step_0: "Step 0 · Tool Plan",
    tool_step_1: "Step 1 · Synthesis",
    tool_step_2: "Step 2 · Synthesis",
    final_answer: "Final Answer",
    direct_reply: "Direct Reply",
    coding: "Coding",
    general: "General",
    research: "Research",
  };
  if (known[low]) return known[low];
  return titleWords(s.replace(/:/g, " · "));
}

export function formatToolDisplayName(raw: string | null | undefined): string {
  const s = String(raw ?? "").trim();
  if (!s) return "Tool";
  const known: Record<string, string> = {
    fs_list: "List Files",
    fs_read: "Read File",
    fs_write: "Write File",
    workspace_write: "Workspace Write",
    sandbox_exec: "Sandbox Exec",
    web_search: "Web Search",
    memory_recall: "Memory Recall",
    sky_observe: "Sky Observe",
    vision_look: "Vision Look",
    hud_dispatch: "HUD Dispatch",
    goal_manage: "Goal Manage",
    mission_manage: "Mission Manage",
    code_diff_snapshot: "Code Diff",
  };
  const low = s.toLowerCase();
  if (known[low]) return known[low];
  if (low.startsWith("mcp__")) {
    const parts = s.split("__").slice(1);
    return `MCP · ${parts.map(titleWords).join(" / ")}`;
  }
  return titleWords(s);
}

export function formatDurationMs(ms: number | null | undefined): string {
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms < 0) return "—";
  if (ms < 1000) return `${Math.round(ms)} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(2)} s`;
  const mins = Math.floor(ms / 60_000);
  const secs = ((ms % 60_000) / 1000).toFixed(1);
  return `${mins}m ${secs}s`;
}

export function formatClockAndAge(
  tsIso: string | null | undefined,
  nowMs = Date.now()
): { clock: string; age: string; full: string } {
  const s = String(tsIso ?? "").trim();
  if (!s) return { clock: "—", age: "—", full: "—" };
  const parsed = Date.parse(s);
  if (!Number.isFinite(parsed)) {
    return { clock: s.slice(0, 8) || "—", age: "—", full: s };
  }
  const d = new Date(parsed);
  const clock = d.toLocaleTimeString("en-GB", { hour12: false });
  const full = `${d.toISOString().slice(0, 10)} ${clock}`;
  const diffSec = Math.max(0, Math.round((nowMs - parsed) / 1000));
  let age = "just now";
  if (diffSec < 60) age = `${diffSec}s ago`;
  else if (diffSec < 3600) age = `${Math.floor(diffSec / 60)}m ago`;
  else if (diffSec < 86_400) age = `${Math.floor(diffSec / 3600)}h ago`;
  else age = `${Math.floor(diffSec / 86_400)}d ago`;
  return { clock, age, full };
}

export function collectRouteOptions(turns: TurnTraceItem[]): Array<{ value: string; label: string; count: number }> {
  const map = new Map<string, number>();
  for (const t of turns) {
    const key = t.route.trim() || "unknown";
    map.set(key, (map.get(key) ?? 0) + 1);
  }
  return Array.from(map.entries())
    .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
    .map(([value, count]) => ({
      value,
      label: `${formatActivityLabel(value)} (${count})`,
      count,
    }));
}

export function filterAndSortTurns(
  turns: TurnTraceItem[],
  opts: {
    status: TurnStatusFilter;
    route: string;
    query: string;
    sortKey: ActivitySortKey;
    sortDir: SortDir;
  }
): TurnTraceItem[] {
  const q = opts.query.trim().toLowerCase();
  const filtered = turns.filter((t) => {
    const st = classifyTurnStatus(t);
    if (opts.status === "succeeded" && st !== "succeeded") return false;
    if (opts.status === "failed" && st !== "failed") return false;
    if (opts.status === "tools" && !hasToolActivity(t)) return false;

    if (opts.route && opts.route !== "all") {
      const rKey = t.route.trim() || "unknown";
      if (rKey !== opts.route) return false;
    }

    if (q) {
      const hay = [
        t.turn_id,
        t.input_text,
        t.speech,
        t.route,
        formatActivityLabel(t.route),
        t.role_model,
        t.family,
        t.task_class,
        t.verifier_type,
        ...t.model_calls.map((m) => `${m.provider} ${m.model} ${m.error}`),
        ...t.tool_calls.map((c) => `${c.tool_name} ${formatToolDisplayName(c.tool_name)} ${c.error}`),
      ]
        .join(" ")
        .toLowerCase();
      if (!hay.includes(q)) return false;
    }
    return true;
  });

  const dir = opts.sortDir === "asc" ? 1 : -1;
  return [...filtered].sort((a, b) => {
    let cmp = 0;
    switch (opts.sortKey) {
      case "ts": {
        const ta = Date.parse(a.ts) || 0;
        const tb = Date.parse(b.ts) || 0;
        cmp = ta - tb;
        break;
      }
      case "status":
        cmp = classifyTurnStatus(a).localeCompare(classifyTurnStatus(b));
        break;
      case "route":
        cmp = formatActivityLabel(a.route).localeCompare(formatActivityLabel(b.route));
        break;
      case "model":
        cmp = (a.role_model || "").localeCompare(b.role_model || "");
        break;
      case "tools":
        cmp = a.tool_calls.length - b.tool_calls.length;
        break;
      case "elapsed_ms":
        cmp = a.elapsed_ms - b.elapsed_ms;
        break;
    }
    if (cmp !== 0) return cmp * dir;
    return b.turn_id.localeCompare(a.turn_id);
  });
}

export function sanitizeActivityError(err: unknown): { summary: string; detail: string } {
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

