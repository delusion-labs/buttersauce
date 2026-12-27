import { describe, expect, it } from "vitest";
import {
  SANDBOX_DIFF_PROMPT,
  SCREEN_LOOK_PROMPT,
  UNIQUE_LAUNCH_CARDS,
  formatDoctorLaunchSummary,
  resolvePhonePairingTarget,
} from "./first-run-actions";

describe("first-run unique launch cards", () => {
  it("exposes eight capabilities including live Burn Test attack drill", () => {
    expect(UNIQUE_LAUNCH_CARDS).toHaveLength(8);
    expect(UNIQUE_LAUNCH_CARDS.map((card) => card.kind)).toEqual([
      "ask_screen",
      "open_vision",
      "prove_local",
      "burn_test",
      "sandbox_diff",
      "open_activity",
      "open_memory",
      "pair_phone",
    ]);
  });

  it("keeps screen and sandbox prompts local and reviewable", () => {
    expect(SCREEN_LOOK_PROMPT.toLowerCase()).toContain("look at my screen");
    expect(SCREEN_LOOK_PROMPT.toLowerCase()).toContain("this machine");
    expect(SANDBOX_DIFF_PROMPT).toContain("Code Diff");
    expect(SANDBOX_DIFF_PROMPT.toLowerCase()).toContain("do not apply");
  });

  it("formats doctor proof without dumping raw payloads", () => {
    const text = formatDoctorLaunchSummary(
      [
        {
          id: "bwrap",
          name: "Bubblewrap Containment",
          status: "ok",
          detail: "Unprivileged user namespace sandbox operational",
        },
      ],
      true
    );
    expect(text).toContain("Local Only is ON");
    expect(text).toContain("OK · Bubblewrap Containment");
    expect(text).not.toContain("api_key");
  });

  it("prefers live phone_relay, then Tailscale, then LAN, then loopback for phone pairing", () => {
    expect(
      resolvePhonePairingTarget({
        hive: {
          phone_relay: { url: "http://192.168.1.237:7856/mobile" },
          tailscale: { ipv4: "100.88.1.10" },
        },
      }).url
    ).toBe("http://192.168.1.237:7856/mobile");
    expect(
      resolvePhonePairingTarget({
        hive: { tailscale: { ipv4: "100.88.1.10" }, lan: { ipv4: "192.168.1.20" } },
      }).url
    ).toBe("http://100.88.1.10:7856/mobile");
    expect(
      resolvePhonePairingTarget({
        hive: { lan: { ipv4: "10.0.0.8" } },
      })
    ).toMatchObject({
      url: "http://10.0.0.8:7856/mobile",
      kind: "lan",
    });
    expect(resolvePhonePairingTarget({ hive: {} }).kind).toBe("loopback");
  });
});
