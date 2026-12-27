import { describe, expect, it } from "vitest";
import {
  computeObjectContainRect,
  computeStreamStatus,
  formatBytes,
  formatFrameAge,
  formatHumanLabel,
  formatLatencyMs,
  layoutVisionDetections,
  normalizeDetections,
  resolvePrivacyBadge,
  sanitizeVisionError,
} from "./vision-math";

describe("vision-math object-contain geometry", () => {
  it("letterboxes 16:9 stream accurately inside taller container", () => {
    const r = computeObjectContainRect(800, 600, 1280, 720, 1);
    expect(r.width).toBeCloseTo(800, 2);
    expect(r.height).toBeCloseTo(450, 2);
    expect(r.left).toBeCloseTo(0, 2);
    expect(r.top).toBeCloseTo(75, 2);
  });

  it("pillarboxes 4:3 stream accurately inside wide container", () => {
    const r = computeObjectContainRect(1000, 500, 800, 600, 1);
    expect(r.height).toBeCloseTo(500, 2);
    expect(r.width).toBeCloseTo(666.67, 1);
    expect(r.left).toBeCloseTo(166.67, 1);
    expect(r.top).toBeCloseTo(0, 2);
  });
});

describe("vision-math dense detection alignment and collision avoidance", () => {
  it("aligns boxes strictly inside object-contain bounds with 0 label collisions on 14 dense detections", () => {
    const frame = computeObjectContainRect(840, 580, 1280, 720, 1);
    const raw = Array.from({ length: 14 }, (_, i) => ({
      label: i % 2 === 0 ? `motion_zone_${i + 1}` : `workbench_item_${i + 1}`,
      conf: 0.96 - i * 0.03,
      x: 0.08 + (i % 4) * 0.2,
      y: 0.08 + Math.floor(i / 4) * 0.22,
      w: 0.16,
      h: 0.15,
    }));
    const norm = normalizeDetections(raw);
    const layout = layoutVisionDetections(norm, frame, norm[0].id, true);

    expect(layout.boxes.length).toBe(14);
    expect(layout.labels.length).toBeGreaterThanOrEqual(8);

    // Every box and every label stays strictly inside object-contain frameRect
    for (const b of layout.boxes) {
      expect(b.x).toBeGreaterThanOrEqual(frame.left - 0.5);
      expect(b.y).toBeGreaterThanOrEqual(frame.top - 0.5);
      expect(b.x + b.w).toBeLessThanOrEqual(frame.left + frame.width + 0.5);
      expect(b.y + b.h).toBeLessThanOrEqual(frame.top + frame.height + 0.5);
    }

    let lblOv = 0;
    for (let i = 0; i < layout.labels.length; i++) {
      const a = layout.labels[i];
      expect(a.x).toBeGreaterThanOrEqual(frame.left);
      expect(a.y).toBeGreaterThanOrEqual(frame.top);
      expect(a.x + a.width).toBeLessThanOrEqual(frame.left + frame.width);
      expect(a.y + a.height).toBeLessThanOrEqual(frame.top + frame.height);
      for (let j = i + 1; j < layout.labels.length; j++) {
        const b = layout.labels[j];
        if (
          a.x < b.x + b.width &&
          a.x + a.width > b.x &&
          a.y < b.y + b.height &&
          a.y + a.height > b.y
        ) {
          lblOv++;
        }
      }
    }
    expect(lblOv).toBe(0);
  });
});

describe("vision-math privacy firewall & honest stream status", () => {
  it("never reports LOCAL ONLY when screen cloud VLM is enabled", () => {
    const cloudScreen = resolvePrivacyBadge({
      source: "screen",
      localOnly: false,
      sessionOn: true,
      cloudOn: true,
      cloudProvider: "nim",
      cloudKeysConfigured: true,
    });
    expect(cloudScreen.mode).toBe("cloud");
    expect(cloudScreen.badge).toBe("CLOUD VLM ENABLED");
    expect(cloudScreen.tone).toBe("warn");

    const localScreen = resolvePrivacyBadge({
      source: "screen",
      localOnly: false,
      sessionOn: true,
      cloudOn: false,
      cloudProvider: "nim",
      cloudKeysConfigured: true,
    });
    expect(localScreen.mode).toBe("local");
    expect(localScreen.badge).toBe("LOCAL ONLY");

    const strictLocal = resolvePrivacyBadge({
      source: "camera",
      localOnly: true,
      sessionOn: true,
      cloudOn: true,
      cloudProvider: "gemini",
      cloudKeysConfigured: true,
    });
    expect(strictLocal.mode).toBe("local");
    expect(strictLocal.badge).toBe("LOCAL ONLY");
  });

  it("flags stale frames honestly instead of LIVE", () => {
    const stale = computeStreamStatus({
      source: "camera",
      paused: false,
      cameraOffline: false,
      cameraLive: true,
      latestSeq: 55,
      lastFrameAgeMs: 4200,
      hasPartialError: false,
      sessionOn: true,
      usb2Limit: false,
    });
    expect(stale.badge).toBe("STALE");
    expect(stale.paneStatus).toBe("warn");
    expect(stale.stale).toBe(true);

    const live = computeStreamStatus({
      source: "camera",
      paused: false,
      cameraOffline: false,
      cameraLive: true,
      latestSeq: 55,
      lastFrameAgeMs: 85,
      hasPartialError: false,
      sessionOn: true,
      usb2Limit: false,
    });
    expect(live.badge).toBe("LIVE");
    expect(live.paneStatus).toBe("live");
  });

  it("formats human labels, frame age, bytes, latency, and errors cleanly", () => {
    expect(formatHumanLabel("motion_center")).toBe("Motion Center");
    expect(formatHumanLabel("status_led_bank")).toBe("Status LED Bank");
    expect(formatHumanLabel("usb_cable_lead")).toBe("USB Cable Lead");
    expect(formatHumanLabel("MJPG")).toBe("MJPEG");
    expect(formatHumanLabel("4k")).toBe("4K");
    expect(formatHumanLabel("nim")).toBe("NVIDIA NIM");
    expect(formatFrameAge(42)).toBe("42 ms");
    expect(formatFrameAge(4800)).toBe("4.8s");
    expect(formatFrameAge(null)).toBe("—");
    expect(formatBytes(86016)).toBe("84.0 KB");
    expect(formatLatencyMs(412)).toBe("412 ms");
    expect(sanitizeVisionError("HTTP 502: http_502 upstream timeout")).toBe(
      "HTTP 502 · upstream timeout"
    );
  });
});


describe("vision-math createSerialPoller non-overlapping snapshot guard", () => {
  it("skips overlapping ticks while in-flight and halts cleanly on stop()", async () => {
    const { createSerialPoller } = await import("./vision-math");
    let calls = 0;
    let releaseFirst!: () => void;
    const firstDone = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });

    const poller = createSerialPoller(async () => {
      calls += 1;
      if (calls === 1) {
        await firstDone;
      }
    }, 15);

    poller.start();
    await new Promise((r) => setTimeout(r, 55));
    // Multiple 15ms intervals elapsed while call #1 was still pending -> must remain 1
    expect(calls).toBe(1);
    expect(poller.isInFlight()).toBe(true);

    releaseFirst();
    await new Promise((r) => setTimeout(r, 35));
    expect(calls).toBeGreaterThanOrEqual(2);

    poller.stop();
    const afterStop = calls;
    await new Promise((r) => setTimeout(r, 45));
    expect(calls).toBe(afterStop);
  });

  it("handles detections with missing or undefined labels without crashing", () => {
    const placed = layoutVisionDetections(
      [
        {
          id: "d-undef",
          label: undefined as unknown as string,
          conf: 0.75,
          x: 0.2,
          y: 0.2,
          w: 0.3,
          h: 0.3,
        },
      ],
      { x: 0, y: 0, width: 640, height: 360 },
      null,
      true
    );
    expect(placed.boxes.length).toBe(1);
    expect(placed.boxes[0].color.startsWith("#")).toBe(true);
  });
});
