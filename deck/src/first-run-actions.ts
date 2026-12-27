export interface UniqueLaunchCard {
  id: string;
  title: string;
  detail: string;
  kind:
    | "ask_screen"
    | "open_vision"
    | "prove_local"
    | "burn_test"
    | "sandbox_diff"
    | "open_activity"
    | "open_memory"
    | "pair_phone";
}

export const SCREEN_LOOK_PROMPT =
  "Look at my screen and describe exactly what you see. Quote visible window titles and text. Stay on this machine.";

export const SANDBOX_DIFF_PROMPT =
  "Propose a tiny safe comment-only change in README.md. Put the diff in Code Diff and do not apply it.";

export const UNIQUE_LAUNCH_CARDS: UniqueLaunchCard[] = [
  {
    id: "look-screen",
    title: "Look at my screen",
    detail: "Turns on local screen sight, shows this desktop live, and describes the visible windows.",
    kind: "ask_screen",
  },
  {
    id: "open-vision",
    title: "See my camera",
    detail: "Opens the local Vision firewall: live camera, snapshots, and sensitive-window pause.",
    kind: "open_vision",
  },
  {
    id: "prove-local",
    title: "Prove I stay local",
    detail: "Runs Doctor: Bubblewrap containment, local model reachability, and the privacy lock.",
    kind: "prove_local",
  },
  {
    id: "burn-test",
    title: "Run Burn Test",
    detail: "Live 4-vector attack drill: bwrap ~/.ssh block, poisoned SKILL.md, /etc traversal, and voice replay.",
    kind: "burn_test",
  },
  {
    id: "sandbox-diff",
    title: "Propose a sandboxed edit",
    detail: "Asks for a reviewable git worktree diff you can Apply or Reject. Nothing lands until you say so.",
    kind: "sandbox_diff",
  },
  {
    id: "open-activity",
    title: "Audit every tool call",
    detail: "Opens the SQLite activity ledger: turns, fallbacks, autonomy decisions, and tool outputs.",
    kind: "open_activity",
  },
  {
    id: "open-memory",
    title: "Search machine memory",
    detail: "Opens the local Memory Graph: FTS5, optional sqlite-vec, citations, and workstation facts.",
    kind: "open_memory",
  },
  {
    id: "pair-phone",
    title: "Pair my phone",
    detail: "Shows a QR code for the local phone page so this Linux agent can take asks from your phone.",
    kind: "pair_phone",
  },
];

export interface DoctorCheckLike {
  id?: string;
  name?: string;
  status?: string;
  detail?: string;
}

export function formatDoctorLaunchSummary(
  checks: DoctorCheckLike[],
  localOnly: boolean
): string {
  const rows = checks
    .filter((chk) => typeof chk.name === "string" && chk.name.trim())
    .map((chk) => {
      const status = (chk.status || "unknown").toUpperCase();
      const detail = (chk.detail || "").trim();
      return detail ? `${status} · ${chk.name}: ${detail}` : `${status} · ${chk.name}`;
    });
  const privacy = localOnly
    ? "Local Only is ON. Cloud discovery, remote MCP, and outbound research fail closed."
    : "Local Only is OFF. Turn it on here when you want fail-closed privacy.";
  if (rows.length === 0) {
    return `${privacy} Doctor returned no checks.`;
  }
  return `${privacy}\n${rows.join("\n")}`;
}

export type PhonePairingKind = "tailscale" | "lan" | "loopback";

export interface PhonePairingTarget {
  url: string;
  kind: PhonePairingKind;
  note: string;
}

function ipv4FromUnknown(value: unknown): string {
  if (typeof value === "string") return value.trim();
  if (value && typeof value === "object" && "ipv4" in value) {
    const ip = (value as { ipv4?: unknown }).ipv4;
    return typeof ip === "string" ? ip.trim() : "";
  }
  return "";
}

export function resolvePhonePairingTarget(
  telemetryRaw: Record<string, unknown> | null | undefined
): PhonePairingTarget {
  const hive =
    telemetryRaw?.hive && typeof telemetryRaw.hive === "object"
      ? (telemetryRaw.hive as Record<string, unknown>)
      : (telemetryRaw ?? {});
  const relayObj =
    (hive.phone_relay && typeof hive.phone_relay === "object"
      ? (hive.phone_relay as Record<string, unknown>)
      : null) ||
    (telemetryRaw?.phone_relay && typeof telemetryRaw.phone_relay === "object"
      ? (telemetryRaw.phone_relay as Record<string, unknown>)
      : null);
  const relayUrl = typeof relayObj?.url === "string" ? relayObj.url.trim() : "";
  if (relayUrl && !relayUrl.includes("127.0.0.1")) {
    return {
      url: relayUrl,
      kind: "lan",
      note: "Scan on your phone (same Wi-Fi) to open the live Buttersauce mobile relay.",
    };
  }
  const tailscaleIp = ipv4FromUnknown(hive.tailscale) || ipv4FromUnknown(telemetryRaw?.tailscale);
  if (tailscaleIp) {
    return {
      url: `http://${tailscaleIp}:7856/mobile`,
      kind: "tailscale",
      note: "Scan this Tailscale URL from your phone.",
    };
  }
  const lanIp = ipv4FromUnknown(hive.lan) || ipv4FromUnknown(telemetryRaw?.lan);
  if (lanIp && lanIp !== "127.0.0.1") {
    return {
      url: `http://${lanIp}:7856/mobile`,
      kind: "lan",
      note: "Scan this LAN URL from a phone on the same Wi-Fi network.",
    };
  }
  return {
    url: "http://127.0.0.1:7855/mobile",
    kind: "loopback",
    note: "This URL opens on this machine. Start buttersauce-phone on your LAN IP for phone scanning.",
  };
}
