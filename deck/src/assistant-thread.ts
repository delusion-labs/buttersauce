import type { TraceEntry } from "./hud-helpers";

export type ThreadSource = "Typed" | "Voice";

export interface ThreadRow {
  id: number;
  ts: string;
  kind: "user" | "assistant" | "tool" | "error" | "system";
  source?: ThreadSource;
  title: string;
  summary: string;
  detail?: string;
  durationMs?: number;
  launch?: {
    label: string;
    path: string;
    command: string;
    cwd: string;
  };
  diff?: string;
  terminal?: {
    stdout: string;
    stderr: string;
    exitCode: number | null;
  };
}

function asRecord(raw: unknown): Record<string, unknown> {
  return raw && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
}

export function userBubble(text: string, source: ThreadSource, ts: string, id: number): TraceEntry {
  return {
    id,
    ts,
    tagCls: "heard",
    badge: source === "Voice" ? "You · Voice" : "You · Typed",
    text,
    raw: { source },
  };
}

export function compactToolSummary(tool: string, raw: unknown): string {
  const rec = asRecord(raw);
  const summary = String(rec.summary ?? "").trim();
  if (summary && summary !== "ok") return summary;
  const preview = String(rec.output_preview ?? rec.text ?? "").trim();
  if (preview && preview !== "ok") {
    try {
      const parsed = JSON.parse(preview) as Record<string, unknown>;
      if (typeof parsed.error === "string") return `${tool} · ${parsed.error}`;
      if (typeof parsed.path === "string") return `${tool} · ${parsed.path}`;
    } catch {
      return `${tool} · ${preview.slice(0, 80)}`;
    }
  }
  const ms = Number(rec.duration_ms ?? 0);
  return Number.isFinite(ms) && ms > 0 ? `${tool} · ${ms} ms` : tool;
}

export function launchCardFromRaw(raw: unknown): ThreadRow["launch"] | undefined {
  const rec = asRecord(raw);
  const preview = String(rec.output_preview ?? "");
  let parsed: Record<string, unknown> = rec;
  if (preview.startsWith("{")) {
    try {
      parsed = { ...rec, ...(JSON.parse(preview) as Record<string, unknown>) };
    } catch {
      parsed = rec;
    }
  }
  const card = asRecord(parsed.approval_card);
  const path = String(card.path ?? parsed.path ?? "");
  const label = String(card.label ?? (path ? `Launch ${path.split("/").pop()}` : ""));
  if (card.kind !== "gui_launch" && parsed.needs_approval !== true) return undefined;
  if (!path) return undefined;
  return {
    label: label || `Launch ${path.split("/").pop()}`,
    path,
    command: String(card.command ?? parsed.command ?? `python3 ${path}`),
    cwd: String(card.cwd ?? parsed.cwd ?? ""),
  };
}

export function threadRowsFromTraces(traces: TraceEntry[]): ThreadRow[] {
  return traces.map((row) => {
    const raw = asRecord(row.raw);
    if (row.tagCls === "heard") {
      const source: ThreadSource = row.badge.includes("Voice") ? "Voice" : "Typed";
      return {
        id: row.id,
        ts: row.ts,
        kind: "user",
        source,
        title: "You",
        summary: row.text,
      };
    }
    if (row.tagCls === "tool") {
      const tool = String(raw.tool ?? row.badge.replace(/^Result · /, "") ?? "tool");
      const preview = String(raw.output_preview ?? "");
      let diff: string | undefined;
      let terminal: ThreadRow["terminal"];
      if (preview.startsWith("{")) {
        try {
          const parsed = JSON.parse(preview) as Record<string, unknown>;
          if (typeof parsed.diff === "string") diff = parsed.diff;
          if (parsed.stdout !== undefined || parsed.exit_code !== undefined) {
            terminal = {
              stdout: String(parsed.stdout ?? ""),
              stderr: String(parsed.stderr ?? ""),
              exitCode: typeof parsed.exit_code === "number" ? parsed.exit_code : null,
            };
          }
        } catch {
          // preview is not JSON
        }
      }
      return {
        id: row.id,
        ts: row.ts,
        kind: "tool",
        title: tool,
        summary: compactToolSummary(tool, row.raw ?? { summary: row.text }),
        detail: preview || row.text,
        durationMs: Number(raw.duration_ms ?? 0) || undefined,
        launch: launchCardFromRaw(row.raw),
        diff,
        terminal,
      };
    }
    if (row.tagCls === "err") {
      return { id: row.id, ts: row.ts, kind: "error", title: "Error", summary: row.text };
    }
    if (row.tagCls === "speak") {
      return { id: row.id, ts: row.ts, kind: "assistant", title: "Assistant", summary: row.text };
    }
    return { id: row.id, ts: row.ts, kind: "system", title: row.badge, summary: row.text };
  });
}

export function stepLabel(tool: string, args: unknown): string {
  const rec = asRecord(args);
  if (tool === "glob_files" || tool === "fs_list" || tool === "list_dir") return "Searching files…";
  if (tool === "read_file_range" || tool === "fs_read") {
    const path = String(rec.path ?? "file");
    return `Reading ${path.split("/").pop() || path}…`;
  }
  if (tool === "run_command" || tool === "verify_workspace") return "Running check…";
  if (tool === "edit_file" || tool === "write_file" || tool === "workspace_write") return "Editing file…";
  if (tool === "desktop_open") return "Preparing launch…";
  return `Running ${tool}…`;
}
