import { describe, expect, it } from "vitest";
import {
  computeWaveformBars,
  formatDockEnum,
  formatLanguageLockLabel,
  formatVoiceFxLabel,
  normalizeRegistryRole,
  parseTelemetryMetrics,
  resolveDockCoreState,
  sanitizeDockError,
} from "./dock-helpers";

describe("dock-helpers", () => {
  it("parses real backend cpu.percent and mem.{used_gb,total_gb} telemetry cleanly", () => {
    const parsed = parseTelemetryMetrics({
      bus_ok: true,
      worktrees: 2,
      iphone: "up",
      gpu_util: 18,
      gpu_free_mib: 19456,
      local_only: true,
      hive: {
        cpu: { ok: true, percent: 24.6 },
        mem: { ok: true, used_gb: 14.23, total_gb: 64 },
        gpu: { ok: true, util: 18, mem_free_mb: 19456 },
        provider_pool: { local_model: "qwen2.5:14b-instruct", gpu_throttled: false },
        tailscale: { ok: true, ipv4: "100.88.1.10" },
        tailscale_peers: { ok: true, iphone_online: true },
      },
    });
    expect(parsed.cpuText).toBe("25%");
    expect(parsed.ramText).toBe("14.2/64G");
    expect(parsed.gpuText).toBe("18% · 19.0G");
    expect(parsed.modelText).toBe("qwen2.5:14b-instruct");
    expect(parsed.iphoneState).toBe("up");
    expect(parsed.iphoneText).toBe("Connected");
    expect(parsed.pairingUrl).toBe("http://100.88.1.10:7855/mobile");
    expect(parsed.pairingIsTailscale).toBe(true);
    expect(parsed.worktrees).toBe(2);
    expect(parsed.localOnly).toBe(true);
  });

  it("renders honest em-dashes when telemetry fields are absent", () => {
    const parsed = parseTelemetryMetrics({ bus_ok: false, hive: {} });
    expect(parsed.cpuText).toBe("—");
    expect(parsed.ramText).toBe("—");
    expect(parsed.gpuText).toBe("—");
    expect(parsed.modelText).toBe("—");
    expect(parsed.iphoneState).toBe("offline");
    expect(parsed.iphoneText).toBe("Offline");
    expect(parsed.pairingIsTailscale).toBe(false);
    expect(parsed.pairingUrl).toBe("http://127.0.0.1:7855/mobile");
  });

  it("humanizes snake_case backend enums cleanly", () => {
    expect(formatDockEnum("tool_grounded")).toBe("Tool Grounded");
    expect(formatDockEnum("ready_to_merge")).toBe("Ready to Merge");
    expect(formatDockEnum("waiting_approval")).toBe("Awaiting Approval");
    expect(formatDockEnum("approval_required")).toBe("Approval Required");
    expect(formatDockEnum("read_only")).toBe("Read Only");
    expect(formatDockEnum("custom_mode_v2")).toBe("Custom Mode V2");
    expect(formatVoiceFxLabel("daftpunk")).toBe("Vocoder");
    expect(formatVoiceFxLabel("natural")).toBe("Natural");
    expect(formatLanguageLockLabel("auto")).toBe("Auto");
    expect(formatLanguageLockLabel("pt")).toBe("PT");
  });

  it("resolves all semantic core states in priority order", () => {
    expect(resolveDockCoreState({ offline: true, degraded: false }).mode).toBe("offline");
    expect(
      resolveDockCoreState({ offline: false, degraded: false, rawVoiceMode: "speaking" }).mode
    ).toBe("speaking");
    expect(
      resolveDockCoreState({ offline: false, degraded: false, activeTool: true }).mode
    ).toBe("tool");
    expect(
      resolveDockCoreState({ offline: false, degraded: false, askBusy: true }).mode
    ).toBe("thinking");
    expect(
      resolveDockCoreState({ offline: false, degraded: false, rawVoiceMode: "listening" }).mode
    ).toBe("listening");
    expect(resolveDockCoreState({ offline: false, degraded: true }).mode).toBe("degraded");
    expect(resolveDockCoreState({ offline: false, degraded: false }).mode).toBe("idle");
  });

  it("never produces fake waveform bars when idle, offline, or silent", () => {
    expect(computeWaveformBars({ mode: "idle", rms: 0.4, wave: [0.2, 0.3] }).active).toBe(false);
    expect(computeWaveformBars({ mode: "offline", rms: 0.4, wave: [0.2] }).active).toBe(false);
    expect(computeWaveformBars({ mode: "thinking", rms: 0, wave: [] }).active).toBe(false);
    expect(computeWaveformBars({ mode: "speaking", rms: 0, wave: [] }).active).toBe(false);
    expect(computeWaveformBars({ mode: "listening", rms: 0.0002, wave: [] }).active).toBe(false);

    const liveWave = computeWaveformBars({ mode: "speaking", rms: 0.08, wave: [0.05, 0.12] }, 8);
    expect(liveWave.active).toBe(true);
    expect(liveWave.bars).toHaveLength(8);
    expect(liveWave.bars.every((v) => v > 0 && v <= 1)).toBe(true);

    const liveRmsOnly = computeWaveformBars({ mode: "listening", rms: 0.05, wave: [] }, 6);
    expect(liveRmsOnly.active).toBe(true);
    expect(liveRmsOnly.bars[2]).toBeGreaterThan(liveRmsOnly.bars[0]);
  });

  it("normalizes PascalCase and snake_case registry roles", () => {
    expect(normalizeRegistryRole("GeoMap")).toBe("geo_map");
    expect(normalizeRegistryRole("SkyHub")).toBe("sky_hub");
    expect(normalizeRegistryRole("VisionCam")).toBe("vision_cam");
    expect(normalizeRegistryRole("memory_graph")).toBe("memory_graph");
  });

  it("sanitizes HTTP and transport errors cleanly without duplicate status codes", () => {
    const httpErr = sanitizeDockError("HTTP 502: upstream llm backend failed (502)");
    expect(httpErr.summary).toBe("Upstream llm backend failed (HTTP 502)");
    const netErr = sanitizeDockError("http://127.0.0.1:7855/api/control: Connection refused (os error 111)");
    expect(netErr.summary).toBe("Hive backend unreachable on loopback");
  });
});
