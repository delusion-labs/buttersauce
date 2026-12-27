import { describe, expect, it } from "vitest";
import {
  buildDiagnosticExport,
  filterVisibleTraces,
  formatLogsForClipboard,
  formatToolSummary,
  nextLanguageLockCycle,
  summarizeMissions,
  summarizeTurnTelemetry,
  type TraceEntry,
} from "./hud-helpers";

const SAMPLE_TRACES: TraceEntry[] = [
  { id: 1, ts: "12:00:01", badge: "CTX", tagCls: "sys", text: "win=editor", raw: { win: "editor" } },
  { id: 2, ts: "12:00:02", badge: "THOUGHT s1", tagCls: "think", text: "reasoning step", raw: { step: 1 } },
  { id: 3, ts: "12:00:03", badge: "HIVE", tagCls: "think", text: "routed to ultra", raw: { route: "ultra" } },
  { id: 4, ts: "12:00:04", badge: "ACTION", tagCls: "tool", text: "Editing src/lib.rs" },
  { id: 5, ts: "12:00:05", badge: "OK 45ms", tagCls: "tool", text: "completed", raw: { ok: true } },
  { id: 6, ts: "12:00:06", badge: "SPEAK", tagCls: "speak", text: "Patch verified." },
];

describe("hud-helpers", () => {
  it("hides CTX traces in clean mode", () => {
    const clean = filterVisibleTraces(SAMPLE_TRACES, false);
    expect(clean.some((t) => t.badge === "CTX")).toBe(false);
  });

  it("hides internal THOUGHT and OK lines in clean mode while keeping HIVE and ACTION", () => {
    const clean = filterVisibleTraces(SAMPLE_TRACES, false);
    expect(clean.map((t) => t.badge)).toEqual(["HIVE", "ACTION", "SPEAK"]);
  });

  it("keeps all traces in inspector mode", () => {
    expect(filterVisibleTraces(SAMPLE_TRACES, true)).toHaveLength(6);
  });

  it("formats clipboard logs concisely in clean mode", () => {
    const text = formatLogsForClipboard(SAMPLE_TRACES, false);
    expect(text).toContain("[HIVE] routed to ultra");
    expect(text).toContain("[SPEAK] Patch verified.");
    expect(text).not.toContain('"step": 1');
  });

  it("includes serialized JSON metadata in inspector clipboard logs", () => {
    const text = formatLogsForClipboard(SAMPLE_TRACES, true);
    expect(text).toContain("[CTX] win=editor");
    expect(text).toContain('"step": 1');
  });

  it("returns idle summary for empty turn log", () => {
    const empty = summarizeTurnTelemetry([]);
    expect(empty.turnCount).toBe(0);
    expect(empty.verifierLabel).toBe("IDLE");
    expect(empty.totalCostUsd).toBe(0);
  });

  it("aggregates cumulative cost and escalation count across turns", () => {
    const summary = summarizeTurnTelemetry([
      { role_model: "nvidia/nemotron-3-ultra-550b-a55b", family: "nemotron", verifier_type: "tool_grounded", verifier_passed: true, escalated: true, cost_usd: 0.0012 },
      { role_model: "openai/gpt-oss-20b", family: "gpt-oss", verifier_type: "none", verifier_passed: true, escalated: false, cost_usd: 0.0003 },
    ]);
    expect(summary.totalCostUsd).toBeCloseTo(0.0015, 6);
    expect(summary.escalatedCount).toBe(1);
    expect(summary.turnCount).toBe(2);
  });

  it("flags verifier FAIL when latest turn failed verification", () => {
    const summary = summarizeTurnTelemetry([
      { role_model: "qwen2.5:14b", family: "qwen", verifier_type: "tool_grounded", verifier_passed: false, cost_usd: 0 },
    ]);
    expect(summary.verifierOk).toBe(false);
    expect(summary.verifierLabel).toBe("FAIL");
  });

  it("ignores non-finite cost values gracefully", () => {
    const summary = summarizeTurnTelemetry([
      { role_model: "local", family: "ollama", cost_usd: Number.NaN },
    ]);
    expect(summary.totalCostUsd).toBe(0);
  });

  it("counts active, waiting_approval, and ready_to_merge missions", () => {
    const counts = summarizeMissions([
      { id: "m1", goal: "a", status: "queued", max_steps: 25, current_step: 0, total_cost_usd: 0, approval_required: true, approved: false, summary: "" },
      { id: "m2", goal: "b", status: "running", max_steps: 25, current_step: 4, total_cost_usd: 0.01, approval_required: true, approved: false, summary: "" },
      { id: "m3", goal: "c", status: "waiting_approval", max_steps: 10, current_step: 5, total_cost_usd: 0.02, approval_required: true, approved: false, summary: "" },
      { id: "m4", goal: "d", status: "ready_to_merge", max_steps: 10, current_step: 10, total_cost_usd: 0.03, approval_required: false, approved: true, summary: "" },
    ]);
    expect(counts).toEqual({ running: 2, waitingApproval: 1, readyToMerge: 1, total: 4 });
  });

  it("cycles language lock auto -> en -> pt -> it -> auto", () => {
    expect(nextLanguageLockCycle(null)).toBe("en");
    expect(nextLanguageLockCycle("auto")).toBe("en");
    expect(nextLanguageLockCycle("en")).toBe("pt");
    expect(nextLanguageLockCycle("pt")).toBe("it");
    expect(nextLanguageLockCycle("it")).toBe("auto");
  });

  it("formats MCP tool names nicely with server prefix", () => {
    expect(formatToolSummary("mcp__github__search_code", {})).toBe("MCP [github] -> search_code");
    expect(formatToolSummary("mcp__fs__read_file", {})).toBe("MCP [fs] -> read_file");
  });

  it("formats mission_manage, workspace_write, and speaker_enroll summaries", () => {
    expect(formatToolSummary("mission_manage", { action: "start", goal: "Add tests" })).toBe("Mission start Add tests");
    expect(formatToolSummary("workspace_write", { path: "src/main.rs" })).toBe("Editing workspace file src/main.rs");
    expect(formatToolSummary("speaker_enroll", { name: "Operator" })).toBe("Enrolling voiceprint for Operator");
  });

  it("formats vision_look, web_search, and goal_manage summaries", () => {
    expect(formatToolSummary("vision_look", { action: "capture", source: "screen" })).toBe("Vision capture (screen)");
    expect(formatToolSummary("web_search", { query: "rust ort 2.0" })).toBe("Searching web: rust ort 2.0");
    expect(formatToolSummary("goal_manage", { action: "add", title: "Ship v1" })).toBe("Goal add Ship v1");
  });

  it("builds valid JSON diagnostic export bundle", () => {
    const raw = buildDiagnosticExport({
      traces: SAMPLE_TRACES,
      telemetry: summarizeTurnTelemetry([]),
      missions: [],
      mcpServers: [{ name: "fs", transport: "stdio", enabled: true, connected: true, tool_count: 3 }],
      mcpTools: [],
    });
    const parsed = JSON.parse(raw);
    expect(parsed.traces).toHaveLength(6);
    expect(parsed.mcp.servers[0].name).toBe("fs");
    expect(typeof parsed.exported_at).toBe("string");
  });

  it("preserves tool fallback label for custom tools", () => {
    expect(formatToolSummary("custom_probe", {})).toBe("Running custom_probe");
  });
});
