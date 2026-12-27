import React from "react";

export type ArcMode =
  | "idle"
  | "listening"
  | "thinking"
  | "speaking"
  | "tool"
  | "degraded"
  | "offline";

interface ArcReactorProps {
  mode: ArcMode;
  rms: number;
  wave?: number[];
  throttled?: boolean;
  size?: number;
}

const MODE_META: Record<ArcMode, { label: string; accent: string }> = {
  idle: { label: "Idle", accent: "#9ca3b0" },
  listening: { label: "Listening", accent: "#5b8def" },
  thinking: { label: "Thinking", accent: "#818cf8" },
  speaking: { label: "Speaking", accent: "#f59e0b" },
  tool: { label: "Running Tool", accent: "#34d399" },
  degraded: { label: "Degraded", accent: "#f59e0b" },
  offline: { label: "Offline", accent: "#f87171" },
};

/** Minimal geometric status indicator (Zed/Linear aesthetic, zero sci-fi glow). */
export const ArcReactor: React.FC<ArcReactorProps> = ({
  mode,
  rms,
  throttled = false,
  size = 22,
}) => {
  const meta = MODE_META[mode] ?? MODE_META.idle;
  const level = Number.isFinite(rms) ? Math.min(1, Math.max(0, rms * 12)) : 0;
  const coreRadius =
    mode === "listening" || mode === "speaking"
      ? 4.2 + level * 2.2
      : mode === "thinking" || mode === "tool"
        ? 4.8
        : mode === "offline"
          ? 3.0
          : 3.8;

  const ariaLabel = throttled
    ? `BUTTERSAUCE Core: ${meta.label} (GPU Throttled)`
    : `BUTTERSAUCE Core: ${meta.label}`;

  return (
    <div
      className="nodrag"
      data-testid="arc-reactor"
      data-mode={mode}
      style={{
        position: "relative",
        width: size,
        height: size,
        flexShrink: 0,
        display: "grid",
        placeItems: "center",
      }}
      aria-label={ariaLabel}
    >
      <svg
        viewBox="0 0 32 32"
        width={size}
        height={size}
        role="img"
        aria-label={ariaLabel}
      >
        <circle
          cx="16"
          cy="16"
          r="13"
          fill="none"
          stroke={meta.accent}
          strokeOpacity={throttled ? 0.28 : mode === "idle" ? 0.32 : 0.72}
          strokeWidth="1.5"
          strokeDasharray={
            mode === "offline"
              ? "4 3"
              : mode === "thinking"
                ? "6 3"
                : mode === "degraded"
                  ? "8 3"
                  : undefined
          }
        />
        {mode === "tool" ? (
          <rect
            x="12"
            y="12"
            width="8"
            height="8"
            rx="1.5"
            transform="rotate(45 16 16)"
            fill={meta.accent}
          />
        ) : (
          <circle
            cx="16"
            cy="16"
            r={coreRadius.toFixed(2)}
            fill={meta.accent}
            fillOpacity={mode === "offline" ? 0.75 : 0.95}
          />
        )}
      </svg>
    </div>
  );
};
