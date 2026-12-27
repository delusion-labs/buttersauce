export type AutonomyModeId =
  | "standby"
  | "observer"
  | "ask_first"
  | "interactive"
  | "proactive";

export type DeckTheme = "graphite" | "light" | "high-contrast";

export interface AutonomyProposalData {
  id: string;
  topic: string;
  title: string;
  offer: string;
  confidence: number;
  source: string;
  created_at_ms: number;
  expires_at_ms: number;
  status: string;
}

export interface AutonomySnapshot {
  mode: AutonomyModeId;
  confidence_threshold: number;
  active_proposal: AutonomyProposalData | null;
  call_active: boolean;
  fast_voice_model: string;
}

export interface AutonomyModeMeta {
  id: AutonomyModeId;
  label: string;
  shortDesc: string;
  tone: "muted" | "ok" | "accent" | "warn";
}

export const AUTONOMY_MODES: AutonomyModeMeta[] = [
  {
    id: "standby",
    label: "Standby",
    shortDesc: "Ambient off (wake-word only). Zero interruptions.",
    tone: "muted",
  },
  {
    id: "observer",
    label: "Observer",
    shortDesc: "Silent passive memory logging. Zero speech or cards.",
    tone: "muted",
  },
  {
    id: "ask_first",
    label: "Ask-First",
    shortDesc: "Compact proposal card only — waits for Yes / Later / Dismiss.",
    tone: "accent",
  },
  {
    id: "interactive",
    label: "Interactive",
    shortDesc: "Wake-word or push-to-talk turn-taking with barge-in cancel.",
    tone: "ok",
  },
  {
    id: "proactive",
    label: "Proactive",
    shortDesc: "Hands-busy alerts under cooldown & active-call suppression.",
    tone: "warn",
  },
];

export function normalizeAutonomyMode(raw: unknown): AutonomyModeId {
  const s = String(raw ?? "").trim().toLowerCase().replace(/-/g, "_");
  switch (s) {
    case "standby":
      return "standby";
    case "observer":
      return "observer";
    case "interactive":
      return "interactive";
    case "proactive":
      return "proactive";
    default:
      return "ask_first";
  }
}

export function getAutonomyMeta(mode: AutonomyModeId): AutonomyModeMeta {
  return AUTONOMY_MODES.find((m) => m.id === mode) ?? AUTONOMY_MODES[2];
}

export function computeProposalRemaining(
  proposal: AutonomyProposalData | null,
  nowMs: number
): { remainingSecs: number; pct: number; expired: boolean } {
  if (!proposal) return { remainingSecs: 0, pct: 0, expired: true };
  const total = Math.max(1000, proposal.expires_at_ms - proposal.created_at_ms);
  const rem = Math.max(0, proposal.expires_at_ms - nowMs);
  return {
    remainingSecs: Math.ceil(rem / 1000),
    pct: Math.min(100, Math.max(0, (rem / total) * 100)),
    expired: rem <= 0,
  };
}

export function nextDeckTheme(cur: DeckTheme): DeckTheme {
  if (cur === "graphite") return "light";
  if (cur === "light") return "high-contrast";
  return "graphite";
}

export function formatThemeLabel(theme: DeckTheme): string {
  if (theme === "light") return "Light";
  if (theme === "high-contrast") return "High Contrast";
  return "Graphite";
}

