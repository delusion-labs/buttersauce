import { describe, expect, it } from "vitest";
import {
  accumulateStreamEvent,
  computeWizardNavigation,
  encodePcm16WavBase64,
  formatMissionStatusLabel,
  formatSkillRecipePreview,
  formatSkillRunStats,
  formatVoiceQualityLabel,
  planVisionStreamTeardown,
  validateSkillDraft,
  type AskStreamState,
} from "./studio-helpers";

describe("studio-helpers: Skills validation & run stats", () => {
  it("validates skill name and recipe length cleanly", () => {
    expect(validateSkillDraft("", "")).toEqual({
      nameValid: false,
      recipeValid: false,
      valid: false,
    });
    expect(validateSkillDraft("a", "short")).toEqual({
      nameValid: false,
      recipeValid: false,
      valid: false,
    });
    expect(validateSkillDraft("Build Check", "Run cargo check --workspace")).toEqual({
      nameValid: true,
      recipeValid: true,
      valid: true,
    });
  });

  it("formats honest run stats and never-run fallback", () => {
    expect(formatSkillRunStats(0, 0, null)).toBe("Never run · —");
    expect(formatSkillRunStats(undefined, undefined, undefined)).toBe("Never run · —");
    expect(formatSkillRunStats(1, 0, "2026-12-26T18:30:00Z")).toBe(
      "1 run (1 ok / 0 fail) · 2026-12-26 18:30"
    );
    expect(formatSkillRunStats(3, 2, null)).toBe("5 runs (3 ok / 2 fail)");
  });

  it("extracts readable steps from JSON-encoded skill recipes", () => {
    expect(
      formatSkillRecipePreview('{"name":"GPU","steps":["Run sys_inspect","Check VRAM"]}')
    ).toBe("Run sys_inspect → Check VRAM");
    expect(formatSkillRecipePreview("Plain text recipe")).toBe("Plain text recipe");
    expect(formatSkillRecipePreview("")).toBe("—");
  });
});

describe("studio-helpers: Voice WAV encoder & quality labels", () => {
  it("encodes valid RIFF/WAVE PCM16 mono headers and sample bytes", () => {
    const samples = new Float32Array([0, 0.5, -0.5, 1.0, -1.0]);
    const b64 = encodePcm16WavBase64(samples, 16000);
    const bin = atob(b64);
    expect(bin.length).toBe(44 + samples.length * 2);
    expect(bin.slice(0, 4)).toBe("RIFF");
    expect(bin.slice(8, 12)).toBe("WAVE");
    expect(bin.slice(12, 16)).toBe("fmt ");
    expect(bin.slice(36, 40)).toBe("data");

    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) {
      bytes[i] = bin.charCodeAt(i);
    }
    const view = new DataView(bytes.buffer);
    expect(view.getUint16(20, true)).toBe(1); // PCM
    expect(view.getUint16(22, true)).toBe(1); // mono
    expect(view.getUint32(24, true)).toBe(16000); // sample rate
    expect(view.getUint16(34, true)).toBe(16); // 16-bit
    expect(view.getInt16(44, true)).toBe(0);
    expect(view.getInt16(46, true)).toBeGreaterThan(16000);
    expect(view.getInt16(48, true)).toBeLessThan(-16000);
  });

  it("formats voice quality flags without raw snake_case", () => {
    expect(formatVoiceQualityLabel("ok")).toBe("Good");
    expect(formatVoiceQualityLabel("clipped")).toBe("Clipped");
    expect(formatVoiceQualityLabel("too_quiet")).toBe("Too Quiet");
    expect(formatVoiceQualityLabel("too_short")).toBe("Too Short");
    expect(formatVoiceQualityLabel("low_speech")).toBe("Low Speech");
    expect(formatVoiceQualityLabel("invalid_wav")).toBe("Invalid WAV");
  });
});

describe("studio-helpers: WizardShell step transitions", () => {
  it("computes back/next/final state across a 3-step wizard", () => {
    expect(computeWizardNavigation(0, 3, true)).toEqual({
      canGoBack: false,
      canGoNext: true,
      isFinalStep: false,
      nextStep: 1,
      prevStep: 0,
    });
    expect(computeWizardNavigation(1, 3, false)).toEqual({
      canGoBack: true,
      canGoNext: false,
      isFinalStep: false,
      nextStep: 2,
      prevStep: 0,
    });
    expect(computeWizardNavigation(2, 3, true)).toEqual({
      canGoBack: true,
      canGoNext: true,
      isFinalStep: true,
      nextStep: 2,
      prevStep: 1,
    });
  });
});

describe("studio-helpers: Missions status labels", () => {
  it("humanizes mission lifecycle enums with zero snake_case leaks", () => {
    expect(formatMissionStatusLabel("queued")).toBe("Queued");
    expect(formatMissionStatusLabel("in_progress")).toBe("Running");
    expect(formatMissionStatusLabel("awaiting_approval")).toBe("Awaiting Approval");
    expect(formatMissionStatusLabel("completed")).toBe("Completed");
    expect(formatMissionStatusLabel("failed")).toBe("Failed");
    expect(formatMissionStatusLabel("cancelled")).toBe("Cancelled");
  });
});

describe("studio-helpers: Assistant streaming accumulation & abort", () => {
  it("accumulates incremental token deltas and finalizes turn_id", () => {
    let state: AskStreamState = {
      text: "",
      deltaCount: 0,
      done: false,
      aborted: false,
      error: null,
      turnId: null,
    };
    state = accumulateStreamEvent(state, { kind: "delta", delta: "Hello " });
    state = accumulateStreamEvent(state, { kind: "delta", delta: "world" });
    state = accumulateStreamEvent(state, { kind: "done", reply: "Hello world!", turn_id: "turn-42" });

    expect(state.text).toBe("Hello world!");
    expect(state.deltaCount).toBe(2);
    expect(state.done).toBe(true);
    expect(state.turnId).toBe("turn-42");
    expect(state.error).toBeNull();
  });

  it("ignores late deltas after user abort", () => {
    let state: AskStreamState = {
      text: "Partial",
      deltaCount: 1,
      done: false,
      aborted: false,
      error: null,
      turnId: null,
    };
    state = accumulateStreamEvent(state, { kind: "aborted" });
    state = accumulateStreamEvent(state, { kind: "delta", delta: " ignored" });
    expect(state.aborted).toBe(true);
    expect(state.done).toBe(true);
    expect(state.text).toBe("Partial");
    expect(state.deltaCount).toBe(1);
  });

  it("captures stream errors cleanly", () => {
    const state = accumulateStreamEvent(
      { text: "", deltaCount: 0, done: false, aborted: false, error: null, turnId: null },
      { kind: "error", error: "Upstream 502" }
    );
    expect(state.done).toBe(true);
    expect(state.error).toBe("Upstream 502");
  });
});

describe("studio-helpers: Vision stream teardown & fallback", () => {
  it("revokes active token and clears image src on unmount or Session Off", () => {
    expect(planVisionStreamTeardown("st-abc123", "live", false)).toEqual({
      shouldRevokeToken: false,
      clearImageSrc: false,
      displayMode: "live_mjpeg",
    });
    expect(planVisionStreamTeardown("st-abc123", "live", true)).toEqual({
      shouldRevokeToken: true,
      clearImageSrc: true,
      displayMode: "offline_error",
    });
    expect(planVisionStreamTeardown("ct-xyz", "session_off", false)).toEqual({
      shouldRevokeToken: true,
      clearImageSrc: true,
      displayMode: "paused_session_off",
    });
    expect(planVisionStreamTeardown(null, "offline", false)).toEqual({
      shouldRevokeToken: false,
      clearImageSrc: true,
      displayMode: "offline_error",
    });
  });
});

