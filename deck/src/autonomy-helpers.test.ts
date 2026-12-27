import { describe, expect, it } from "vitest";
import {
  AUTONOMY_MODES,
  computeProposalRemaining,
  formatThemeLabel,
  getAutonomyMeta,
  nextDeckTheme,
  normalizeAutonomyMode,
} from "./autonomy-helpers";

describe("autonomy-helpers", () => {
  it("normalizes all 5 autonomy modes and defaults safely to ask_first", () => {
    expect(AUTONOMY_MODES).toHaveLength(5);
    expect(normalizeAutonomyMode("standby")).toBe("standby");
    expect(normalizeAutonomyMode("observer")).toBe("observer");
    expect(normalizeAutonomyMode("ask-first")).toBe("ask_first");
    expect(normalizeAutonomyMode("interactive")).toBe("interactive");
    expect(normalizeAutonomyMode("proactive")).toBe("proactive");
    expect(normalizeAutonomyMode("unknown")).toBe("ask_first");
    expect(getAutonomyMeta("ask_first").label).toBe("Ask-First");
  });

  it("computes proposal TTL countdown and expiry cleanly", () => {
    const prop = {
      id: "p1",
      topic: "carb_jet",
      title: "Carburetor main jet",
      offer: "Want jetting & cleaning steps?",
      confidence: 0.88,
      source: "ambient_transcript",
      created_at_ms: 1000,
      expires_at_ms: 76000,
      status: "asking",
    };
    const mid = computeProposalRemaining(prop, 38500);
    expect(mid.expired).toBe(false);
    expect(mid.remainingSecs).toBe(38);
    expect(Math.round(mid.pct)).toBe(50);

    const end = computeProposalRemaining(prop, 80000);
    expect(end.expired).toBe(true);
    expect(end.remainingSecs).toBe(0);
    expect(end.pct).toBe(0);
  });

  it("cycles Graphite -> Light -> High Contrast -> Graphite cleanly", () => {
    expect(nextDeckTheme("graphite")).toBe("light");
    expect(nextDeckTheme("light")).toBe("high-contrast");
    expect(nextDeckTheme("high-contrast")).toBe("graphite");
    expect(formatThemeLabel("light")).toBe("Light");
  });
});

