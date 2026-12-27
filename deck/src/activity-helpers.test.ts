import { describe, expect, it } from "vitest";
import {
  classifyTurnStatus,
  collectRouteOptions,
  computeActivityStats,
  computeLatencyBreakdown,
  countFailedModelAttempts,
  filterAndSortTurns,
  formatActivityLabel,
  formatClockAndAge,
  formatDurationMs,
  formatToolDisplayName,
  parseTurnTraceRecords,
  sanitizeActivityError,
} from "./activity-helpers";

const SAMPLE_TURNS = parseTurnTraceRecords([
  {
    turn_id: "turn-001",
    ts: "2026-12-22T18:00:10Z",
    source: "api",
    input_text: "list workspace files",
    task_class: "coding",
    route: "native_tools:fs_list",
    fast_path: false,
    role_model: "llama3.2:latest",
    family: "llama",
    verifier_type: "tool_grounded",
    verifier_passed: true,
    escalated: false,
    cost_usd: 0.0,
    elapsed_ms: 4820,
    speech: "Found 9 files in the workspace.",
    model_calls: [
      {
        turn_id: "turn-001",
        ts: "2026-12-22T18:00:11Z",
        role: "worker_tool_step",
        provider: "ollama-hermes3",
        model: "hermes3:latest",
        family: "hermes",
        purpose: "tool_step_0",
        ok: false,
        error: "HTTP 400: model does not support tools",
        duration_ms: 1420,
        ttft_ms: 0,
        prompt_tokens: 0,
        completion_tokens: 0,
        reasoning_tokens: 0,
      },
      {
        turn_id: "turn-001",
        ts: "2026-12-22T18:00:13Z",
        role: "worker_tool_step",
        provider: "ollama-fast",
        model: "llama3.2:latest",
        family: "llama",
        purpose: "tool_step_0",
        ok: true,
        error: "",
        duration_ms: 2100,
        ttft_ms: 180,
        prompt_tokens: 340,
        completion_tokens: 68,
        reasoning_tokens: 0,
      },
    ],
    tool_calls: [
      {
        turn_id: "turn-001",
        ts: "2026-12-22T18:00:13Z",
        step: 0,
        attempt: 1,
        tool_name: "fs_list",
        args_hash: "0123456789abcdef",
        ok: true,
        error: "",
        duration_ms: 12,
      },
    ],
  },
  {
    turn_id: "turn-002",
    ts: "2026-12-22T18:01:05Z",
    source: "voice",
    input_text: "read missing config",
    task_class: "coding",
    route: "turn_error",
    fast_path: false,
    role_model: "ollama-fast",
    family: "llama",
    verifier_type: "turn_error",
    verifier_passed: false,
    escalated: false,
    cost_usd: 0.0,
    elapsed_ms: 1250,
    speech: "HTTP 502: local inference denied (GPU throttled)",
    model_calls: [],
    tool_calls: [
      {
        turn_id: "turn-002",
        ts: "2026-12-22T18:01:05Z",
        step: 0,
        attempt: 1,
        tool_name: "fs_read",
        args_hash: "abcdef0123456789",
        ok: false,
        error: "No such file or directory",
        duration_ms: 4,
      },
    ],
  },
]);

describe("activity-helpers", () => {
  it("parses real turn records including failed primary model attempts and tool calls", () => {
    expect(SAMPLE_TURNS).toHaveLength(2);
    expect(classifyTurnStatus(SAMPLE_TURNS[0])).toBe("succeeded");
    expect(classifyTurnStatus(SAMPLE_TURNS[1])).toBe("failed");
    expect(countFailedModelAttempts(SAMPLE_TURNS[0])).toBe(1);
    expect(countFailedModelAttempts(SAMPLE_TURNS[1])).toBe(0);
  });

  it("computes honest latency breakdown surfacing unaccounted overhead", () => {
    const bd = computeLatencyBreakdown(SAMPLE_TURNS[0]);
    expect(bd.wallMs).toBe(4820);
    expect(bd.modelMs).toBe(3520);
    expect(bd.toolMs).toBe(12);
    expect(bd.overheadMs).toBe(1288);
    expect(bd.hasSubCalls).toBe(true);
    expect(bd.modelPct + bd.toolPct + bd.overheadPct).toBeCloseTo(100, 0);
  });

  it("computes exact stats and returns null latency when no samples exist", () => {
    const stats = computeActivityStats(SAMPLE_TURNS, SAMPLE_TURNS);
    expect(stats.totalTurns).toBe(2);
    expect(stats.succeededCount).toBe(1);
    expect(stats.failedCount).toBe(1);
    expect(stats.toolTurnsCount).toBe(2);
    expect(stats.toolCallsOk).toBe(1);
    expect(stats.toolCallsFailed).toBe(1);
    expect(stats.medianLatencyMs).toBe(1250);
    expect(stats.p95LatencyMs).toBe(4820);

    const filteredEmptyStats = computeActivityStats(SAMPLE_TURNS, []);
    expect(filteredEmptyStats.totalTurns).toBe(2);
    expect(filteredEmptyStats.visibleTurns).toBe(0);
    expect(filteredEmptyStats.visibleSucceededCount).toBe(0);
    expect(filteredEmptyStats.visibleFailedCount).toBe(0);
    expect(filteredEmptyStats.medianLatencyMs).toBeNull();
    expect(filteredEmptyStats.p95LatencyMs).toBeNull();
  });

  it("humanizes snake_case backend enums cleanly", () => {
    expect(formatActivityLabel("plain_direct")).toBe("Plain Direct");
    expect(formatActivityLabel("tool_grounded")).toBe("Tool Grounded");
    expect(formatActivityLabel("native_tools:fs_list")).toBe("Tools · List Files");
    expect(formatActivityLabel("turn_error")).toBe("Turn Error");
    expect(formatActivityLabel("worker_tool_step")).toBe("Tool Step");
    expect(formatToolDisplayName("mcp__github__list_prs")).toBe("MCP · Github / List Prs");
  });

  it("filters by status, route, query and sorts deterministically", () => {
    const failedOnly = filterAndSortTurns(SAMPLE_TURNS, {
      status: "failed",
      route: "all",
      query: "",
      sortKey: "ts",
      sortDir: "desc",
    });
    expect(failedOnly.map((t) => t.turn_id)).toEqual(["turn-002"]);

    const byModelErr = filterAndSortTurns(SAMPLE_TURNS, {
      status: "all",
      route: "all",
      query: "hermes3",
      sortKey: "elapsed_ms",
      sortDir: "desc",
    });
    expect(byModelErr.map((t) => t.turn_id)).toEqual(["turn-001"]);

    const byLatencyAsc = filterAndSortTurns(SAMPLE_TURNS, {
      status: "all",
      route: "all",
      query: "",
      sortKey: "elapsed_ms",
      sortDir: "asc",
    });
    expect(byLatencyAsc.map((t) => t.turn_id)).toEqual(["turn-002", "turn-001"]);

    const routes = collectRouteOptions(SAMPLE_TURNS);
    expect(routes).toHaveLength(2);
  });

  it("formats durations, relative timestamps, and sanitized errors cleanly", () => {
    expect(formatDurationMs(null)).toBe("—");
    expect(formatDurationMs(420)).toBe("420 ms");
    expect(formatDurationMs(4820)).toBe("4.82 s");

    const ts = formatClockAndAge("2026-12-22T18:00:00Z", Date.parse("2026-12-22T18:02:00Z"));
    expect(ts.age).toBe("2m ago");

    const err = sanitizeActivityError("HTTP 502: turn log query timed out (502)");
    expect(err.summary).toBe("Turn log query timed out (HTTP 502)");
  });
});

