export interface TraceEntry {
  id: number;
  ts: string;
  badge: string;
  tagCls: "heard" | "think" | "tool" | "speak" | "err" | "sys";
  text: string;
  raw?: unknown;
}

export interface TurnLogSummaryItem {
  turn_id?: string;
  role_model?: string;
  family?: string;
  verifier_type?: string;
  verifier_passed?: boolean;
  escalated?: boolean;
  cost_usd?: number;
  elapsed_ms?: number;
}

export interface TelemetrySummary {
  latestModel: string;
  latestFamily: string;
  verifierOk: boolean;
  verifierLabel: string;
  totalCostUsd: number;
  escalatedCount: number;
  turnCount: number;
}

export interface MissionItem {
  id: string;
  goal: string;
  status: string;
  worktree_path?: string | null;
  branch?: string | null;
  max_steps: number;
  current_step: number;
  total_cost_usd: number;
  approval_required: boolean;
  approved: boolean;
  summary: string;
  error?: string | null;
}

export interface MissionCounts {
  running: number;
  waitingApproval: number;
  readyToMerge: number;
  total: number;
}

export interface McpToolEntry {
  qualified_name: string;
  server_name: string;
  tool_name: string;
  description: string;
  tier: string;
}

export interface McpServerEntry {
  name: string;
  transport: string;
  enabled: boolean;
  connected: boolean;
  tool_count: number;
  error?: string | null;
}

export function filterVisibleTraces(traces: TraceEntry[], inspectorMode: boolean): TraceEntry[] {
  return traces.filter((row) => {
    if (inspectorMode) return true;
    if (row.badge === "CTX") return false;
    if (row.badge === "HIVE") return true;
    if (row.tagCls === "think") return false;
    if (row.badge.startsWith("OK ")) return false;
    return true;
  });
}

export function formatLogsForClipboard(traces: TraceEntry[], inspectorMode: boolean): string {
  return filterVisibleTraces(traces, inspectorMode)
    .map((row) => {
      const base = `[${row.ts}] [${row.badge}] ${row.text}`;
      if (inspectorMode && row.raw !== undefined) {
        return `${base}\n${JSON.stringify(row.raw, null, 2)}`;
      }
      return base;
    })
    .join("\n");
}

export function buildDiagnosticExport(input: {
  traces: TraceEntry[];
  telemetry: TelemetrySummary;
  missions: MissionItem[];
  mcpServers: McpServerEntry[];
  mcpTools: McpToolEntry[];
}): string {
  return JSON.stringify(
    {
      exported_at: new Date().toISOString(),
      telemetry: input.telemetry,
      missions: input.missions,
      mcp: {
        servers: input.mcpServers,
        tools: input.mcpTools,
      },
      traces: input.traces,
    },
    null,
    2
  );
}

export function summarizeTurnTelemetry(turns: TurnLogSummaryItem[]): TelemetrySummary {
  if (!Array.isArray(turns) || turns.length === 0) {
    return {
      latestModel: "local/cloud",
      latestFamily: "hive",
      verifierOk: true,
      verifierLabel: "IDLE",
      totalCostUsd: 0,
      escalatedCount: 0,
      turnCount: 0,
    };
  }
  const latest = turns[0] || {};
  const totalCostUsd = turns.reduce(
    (sum, item) => sum + (typeof item.cost_usd === "number" && Number.isFinite(item.cost_usd) ? item.cost_usd : 0),
    0
  );
  const escalatedCount = turns.filter((item) => Boolean(item.escalated)).length;
  const verifierOk = latest.verifier_passed !== false;
  return {
    latestModel: String(latest.role_model || "unknown"),
    latestFamily: String(latest.family || "hive"),
    verifierOk,
    verifierLabel: verifierOk
      ? String(latest.verifier_type || "VERIFIED").toUpperCase()
      : "FAIL",
    totalCostUsd,
    escalatedCount,
    turnCount: turns.length,
  };
}

export function summarizeMissions(missions: MissionItem[]): MissionCounts {
  let running = 0;
  let waitingApproval = 0;
  let readyToMerge = 0;
  for (const m of missions) {
    const st = String(m.status || "").toLowerCase();
    if (st === "queued" || st === "planning" || st === "running") running += 1;
    else if (st === "waiting_approval") waitingApproval += 1;
    else if (st === "ready_to_merge") readyToMerge += 1;
  }
  return {
    running,
    waitingApproval,
    readyToMerge,
    total: missions.length,
  };
}

export function nextLanguageLockCycle(current: string | null | undefined): string {
  const order = ["auto", "en", "pt", "it"];
  const norm = String(current || "auto").toLowerCase();
  const idx = order.indexOf(norm);
  return order[(idx + 1) % order.length];
}

export function formatToolSummary(tool: string, rawArgs: unknown): string {
  const args = (rawArgs && typeof rawArgs === "object" ? rawArgs : {}) as Record<string, unknown>;
  if (tool.startsWith("mcp__")) {
    const parts = tool.split("__");
    const server = parts[1] || "mcp";
    const remoteTool = parts.slice(2).join("__") || tool;
    return `MCP [${server}] -> ${remoteTool}`;
  }
  switch (tool) {
    case "sky_observe":
      return "Observing live sky weather, geomagnetic Kp & ISS telemetry";
    case "vision_look":
      return `Vision ${String(args.action || "look")} (${String(args.source || "camera")})`;
    case "hud_dispatch":
      return `Opening HUD pane: ${String(args.role || "panel")}`;
    case "workspace_write":
      return `Editing workspace file ${String(args.path || "")}`;
    case "desktop_open":
      return `Opening ${String(args.target || "target")}`;
    case "glob_files":
      return `glob_files · ${String(args.pattern || "*")} in ${String(args.root || "~")}`;
    case "grep_content":
      return `grep_content · ${String(args.query || "")}`;
    case "list_dir":
      return `list_dir · ${String(args.path || "")}`;
    case "read_file_range":
      return `read_file_range · ${String(args.path || "")}`;
    case "edit_file":
      return `edit_file · ${String(args.path || "")}`;
    case "write_file":
      return `write_file · ${String(args.path || "")}`;
    case "run_command":
      return `run_command · ${String(args.cmd || "")}`;
    case "symbols_outline":
      return `symbols_outline · ${String(args.path || "")}`;
    case "inspect_diagnostics":
      return "inspect_diagnostics · latest errors";
    case "goal_manage":
      return `Goal ${String(args.action || "list")} ${String(args.title || "")}`.trim();
    case "mission_manage":
      return `Mission ${String(args.action || "list")} ${String(args.goal || args.mission_id || "")}`.trim();
    case "web_search":
      return `Searching web: ${String(args.query || "")}`;
    case "memory_recall":
      return `Searching memory: ${String(args.query || "")}`;
    case "hive_delegate":
      return `Delegating to ${String(args.role || "worker_strong")}`;
    case "speaker_enroll":
      return `Enrolling voiceprint for ${String(args.name || "speaker")}`;
    default:
      return `Running ${tool}`;
  }
}

