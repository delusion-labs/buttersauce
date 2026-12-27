/**
 * Pure helpers for StudioPane (Skills & Voice Biometrics), WizardShell navigation,
 * Missions status formatting, Assistant streaming accumulation, and Vision stream teardown.
 */

export interface SkillDraftCheck {
  nameValid: boolean;
  recipeValid: boolean;
  valid: boolean;
}

export function validateSkillDraft(name: string, recipe: string): SkillDraftCheck {
  const nameValid = name.trim().length >= 2;
  const recipeValid = recipe.trim().length >= 10;
  return {
    nameValid,
    recipeValid,
    valid: nameValid && recipeValid,
  };
}

export function formatSkillRecipePreview(recipe: string): string {
  const trimmed = recipe.trim();
  if (!trimmed) return "—";
  if (trimmed.startsWith("{")) {
    try {
      const parsed = JSON.parse(trimmed) as { steps?: unknown[]; description?: string; recipe?: string };
      if (Array.isArray(parsed.steps) && parsed.steps.length > 0) {
        return parsed.steps
          .map((s) => (typeof s === "string" ? s.trim() : ""))
          .filter(Boolean)
          .join(" → ");
      }
      if (typeof parsed.description === "string" && parsed.description.trim()) {
        return parsed.description.trim();
      }
      if (typeof parsed.recipe === "string" && parsed.recipe.trim()) {
        return parsed.recipe.trim();
      }
    } catch {
      // fall through to raw text
    }
  }
  return trimmed;
}

export function formatSkillRunStats(
  successCount?: number,
  failureCount?: number,
  lastUsed?: string | null
): string {
  const ok = Math.max(0, Number(successCount ?? 0) || 0);
  const fail = Math.max(0, Number(failureCount ?? 0) || 0);
  const total = ok + fail;
  if (total === 0) {
    return "Never run · —";
  }
  const base = `${total} ${total === 1 ? "run" : "runs"} (${ok} ok / ${fail} fail)`;
  if (lastUsed && lastUsed.trim().length > 0) {
    const shortTs = lastUsed.trim().slice(0, 16).replace("T", " ");
    return `${base} · ${shortTs}`;
  }
  return base;
}

export function formatVoiceQualityLabel(quality: string): string {
  switch (quality.trim().toLowerCase()) {
    case "ok":
    case "good":
      return "Good";
    case "clipped":
      return "Clipped";
    case "too_quiet":
      return "Too Quiet";
    case "too_short":
      return "Too Short";
    case "low_speech":
      return "Low Speech";
    case "invalid_wav":
      return "Invalid WAV";
    default:
      return quality
        .replace(/_/g, " ")
        .replace(/\b\w/g, (ch) => ch.toUpperCase())
        .trim() || "—";
  }
}

/**
 * Encode mono Float32 PCM samples (-1.0..1.0) into a standard 44-byte RIFF/WAVE
 * 16-bit signed PCM buffer and return base64.
 */
export function encodePcm16WavBase64(samples: Float32Array, sampleRate: number): string {
  const sr = Math.max(8000, Math.round(sampleRate || 16000));
  const numSamples = samples.length;
  const dataSize = numSamples * 2;
  const buf = new ArrayBuffer(44 + dataSize);
  const view = new DataView(buf);

  const writeAscii = (offset: number, text: string) => {
    for (let i = 0; i < text.length; i += 1) {
      view.setUint8(offset + i, text.charCodeAt(i));
    }
  };

  writeAscii(0, "RIFF");
  view.setUint32(4, 36 + dataSize, true);
  writeAscii(8, "WAVE");
  writeAscii(12, "fmt ");
  view.setUint32(16, 16, true); // PCM chunk size
  view.setUint16(20, 1, true); // PCM format
  view.setUint16(22, 1, true); // mono
  view.setUint32(24, sr, true); // sample rate
  view.setUint32(28, sr * 2, true); // byte rate
  view.setUint16(32, 2, true); // block align
  view.setUint16(34, 16, true); // bits per sample
  writeAscii(36, "data");
  view.setUint32(40, dataSize, true);

  let offset = 44;
  for (let i = 0; i < numSamples; i += 1) {
    const clamped = Math.max(-1, Math.min(1, samples[i] ?? 0));
    const int16 = clamped < 0 ? Math.round(clamped * 0x8000) : Math.round(clamped * 0x7fff);
    view.setInt16(offset, int16, true);
    offset += 2;
  }

  const bytes = new Uint8Array(buf);
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

export interface WizardNavState {
  canGoBack: boolean;
  canGoNext: boolean;
  isFinalStep: boolean;
  nextStep: number;
  prevStep: number;
}

export function computeWizardNavigation(
  step: number,
  totalSteps: number,
  canAdvance: boolean
): WizardNavState {
  const clampedTotal = Math.max(1, totalSteps);
  const current = Math.max(0, Math.min(step, clampedTotal - 1));
  const isFinalStep = current >= clampedTotal - 1;
  return {
    canGoBack: current > 0,
    canGoNext: canAdvance,
    isFinalStep,
    nextStep: isFinalStep ? current : current + 1,
    prevStep: current > 0 ? current - 1 : 0,
  };
}

export function formatMissionStatusLabel(status: string): string {
  switch (status.trim().toLowerCase()) {
    case "queued":
    case "pending":
      return "Queued";
    case "running":
    case "in_progress":
      return "Running";
    case "awaiting_approval":
      return "Awaiting Approval";
    case "completed":
    case "succeeded":
      return "Completed";
    case "failed":
    case "error":
      return "Failed";
    case "cancelled":
    case "canceled":
      return "Cancelled";
    default:
      return status
        .replace(/_/g, " ")
        .replace(/\b\w/g, (ch) => ch.toUpperCase())
        .trim() || "Unknown";
  }
}

export interface AskStreamState {
  text: string;
  deltaCount: number;
  done: boolean;
  aborted: boolean;
  error: string | null;
  turnId: string | null;
}

export interface AskStreamEventPayload {
  kind: "delta" | "done" | "error" | "aborted";
  delta?: string;
  reply?: string;
  error?: string;
  turn_id?: string;
}

export function accumulateStreamEvent(
  prev: AskStreamState,
  ev: AskStreamEventPayload
): AskStreamState {
  if (prev.aborted) {
    return prev;
  }
  if (ev.kind === "delta") {
    const chunk = ev.delta ?? "";
    return {
      ...prev,
      text: prev.text + chunk,
      deltaCount: prev.deltaCount + (chunk.length > 0 ? 1 : 0),
    };
  }
  if (ev.kind === "done") {
    return {
      ...prev,
      text: ev.reply && ev.reply.length > prev.text.length ? ev.reply : prev.text,
      done: true,
      turnId: ev.turn_id ?? prev.turnId,
    };
  }
  if (ev.kind === "aborted") {
    return {
      ...prev,
      done: true,
      aborted: true,
    };
  }
  return {
    ...prev,
    done: true,
    error: ev.error ?? "Stream failed",
  };
}

export interface VisionTeardownPlan {
  shouldRevokeToken: boolean;
  clearImageSrc: boolean;
  displayMode: "live_mjpeg" | "paused_session_off" | "offline_error";
}

export function planVisionStreamTeardown(
  activeToken: string | null,
  mode: "live" | "session_off" | "offline",
  unmounting: boolean
): VisionTeardownPlan {
  if (unmounting || mode !== "live") {
    return {
      shouldRevokeToken: Boolean(activeToken && activeToken.trim().length > 0),
      clearImageSrc: true,
      displayMode: mode === "session_off" ? "paused_session_off" : "offline_error",
    };
  }
  return {
    shouldRevokeToken: false,
    clearImageSrc: false,
    displayMode: "live_mjpeg",
  };
}

