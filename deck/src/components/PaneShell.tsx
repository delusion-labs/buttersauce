import React, { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Minus, Pin, PinOff, X } from "lucide-react";
import { formatPaneTitle, useWorkspaceEmbed } from "./WorkspaceContext";

export type PaneStatus = "live" | "warn" | "error" | "idle";

interface PaneShellProps {
  title: string;
  subtitle?: string;
  status?: PaneStatus;
  statusLabel?: string;
  headerActions?: React.ReactNode;
  children: React.ReactNode;
}

export function PaneShell({
  title,
  subtitle,
  status = "live",
  statusLabel,
  headerActions,
  children,
}: PaneShellProps) {
  const { embedded } = useWorkspaceEmbed();
  const [pinned, setPinned] = useState(true);
  const [chromeErr, setChromeErr] = useState<string | null>(null);
  const displayTitle = formatPaneTitle(title);

  useEffect(() => {
    if (embedded) return;
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        void closePane();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [embedded]);

  async function closePane() {
    const win = getCurrentWindow();
    try {
      await invoke("hud_close", { windowId: win.label });
    } catch {
      try {
        await win.hide();
      } catch {
        await win.close();
      }
    }
  }

  async function togglePin() {
    const next = !pinned;
    setPinned(next);
    setChromeErr(null);
    try {
      await invoke("hud_set_pinned", {
        windowId: getCurrentWindow().label,
        pinned: next,
      });
    } catch (e) {
      setPinned(!next);
      setChromeErr(`Pin failed: ${String(e)}`);
    }
  }

  async function minimizePane() {
    setChromeErr(null);
    try {
      await getCurrentWindow().minimize();
    } catch (e) {
      setChromeErr(`Minimize failed: ${String(e)}`);
    }
  }

  return (
    <div className={`hud-window${embedded ? " ws-embedded-pane" : ""}`}>
      <header
        className="hud-header"
        data-testid="pane-header"
        data-tauri-drag-region={embedded ? undefined : true}
      >
        <div
          className="hud-header-left"
          data-tauri-drag-region={embedded ? undefined : true}
        >
          {!embedded ? (
            <span
              className="hud-title"
              data-tauri-drag-region
            >
              {displayTitle}
            </span>
          ) : null}
          {statusLabel ? (
            <span
              className="hud-status-badge"
              data-testid="pane-status-badge"
            >
              <span className={`hud-led ${status}`} />
              <span>{formatPaneTitle(statusLabel)}</span>
            </span>
          ) : (
            <span className={`hud-led ${status}`} aria-label={status} />
          )}
          {chromeErr ? (
            <span
              className="hud-pill warn pane-chrome-err"
              data-testid="pane-chrome-err"
            >
              {chromeErr}
            </span>
          ) : subtitle ? (
            <span
              className="hud-subtitle"
              data-tauri-drag-region={embedded ? undefined : true}
            >
              {subtitle}
            </span>
          ) : null}
        </div>
        <div className="hud-header-actions">
          {headerActions}
          {!embedded ? (
            <div className="hud-chrome-btns">
              <button
                type="button"
                data-testid="pane-minimize"
                className="hud-icon-btn"
                onClick={() => void minimizePane()}
                aria-label="Minimize"
              >
                <Minus size={13} />
              </button>
              <button
                type="button"
                data-testid="pane-pin"
                className={`hud-icon-btn${pinned ? " active" : ""}`}
                onClick={() => void togglePin()}
                aria-label={pinned ? "Unpin window" : "Pin window"}
              >
                {pinned ? <Pin size={12} /> : <PinOff size={12} />}
              </button>
              <button
                type="button"
                data-testid="pane-close"
                className="hud-icon-btn close"
                onClick={() => void closePane()}
                aria-label="Close"
              >
                <X size={13} />
              </button>
            </div>
          ) : null}
        </div>
      </header>
      <main className="hud-body">{children}</main>
    </div>
  );
}
