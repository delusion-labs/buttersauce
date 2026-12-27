import { describe, expect, it } from "vitest";
import {
  compactToolSummary,
  launchCardFromRaw,
  stepLabel,
  threadRowsFromTraces,
  userBubble,
} from "./assistant-thread";
import type { TraceEntry } from "./hud-helpers";

describe("assistant-thread", () => {
  it("always renders typed and voice user bubbles", () => {
    const typed = userBubble("find the mini game", "Typed", "13:40:00", 1);
    const voice = userBubble("run it for me", "Voice", "13:40:02", 2);
    const rows = threadRowsFromTraces([typed, voice]);
    expect(rows.map((r) => r.kind)).toEqual(["user", "user"]);
    expect(rows[0]?.source).toBe("Typed");
    expect(rows[1]?.source).toBe("Voice");
    expect(rows[0]?.summary).toContain("find the mini game");
  });

  it("replaces bare ok tool cards with compact summaries", () => {
    const traces: TraceEntry[] = [
      {
        id: 3,
        ts: "13:48:33",
        badge: "Result · glob_files",
        tagCls: "tool",
        text: "ok",
        raw: {
          tool: "glob_files",
          summary: "glob_files · 1 match(es) · /home/operator/Desktop/mini_game.py",
          duration_ms: 12,
        },
      },
    ];
    const rows = threadRowsFromTraces(traces);
    expect(rows[0]?.summary).toContain("mini_game.py");
    expect(rows[0]?.summary).not.toBe("ok");
    expect(compactToolSummary("fs_read", { summary: "ok", output_preview: "{\"path\":\"/tmp/a.py\"}" })).toContain("a.py");
  });

  it("builds a launch card and terminal block from tool output", () => {
    const launch = launchCardFromRaw({
      output_preview: JSON.stringify({
        needs_approval: true,
        approval_card: {
          kind: "gui_launch",
          label: "Launch mini_game.py",
          path: "/home/operator/Desktop/mini_game.py",
          command: "python3 /home/operator/Desktop/mini_game.py",
          cwd: "/home/operator/Desktop",
        },
      }),
    });
    expect(launch?.label).toBe("Launch mini_game.py");
    const rows = threadRowsFromTraces([
      {
        id: 4,
        ts: "13:49:00",
        badge: "Result · run_command",
        tagCls: "tool",
        text: "run_command · exit 0 · 142 ms",
        raw: {
          tool: "run_command",
          summary: "run_command · exit 0 · 142 ms",
          output_preview: JSON.stringify({ stdout: "385\n", stderr: "", exit_code: 0 }),
        },
      },
    ]);
    expect(rows[0]?.terminal?.exitCode).toBe(0);
    expect(rows[0]?.terminal?.stdout).toContain("385");
    expect(stepLabel("read_file_range", { path: "/home/operator/Desktop/mini_game.py" })).toContain(
      "Reading mini_game.py"
    );
  });
});
