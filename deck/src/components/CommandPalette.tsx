import React, { useEffect, useMemo, useRef, useState } from "react";
import { Search } from "lucide-react";

export interface PaletteCommand {
  id: string;
  group: "Navigation" | "Actions";
  label: string;
  keywords?: string;
  hint?: string;
  icon: React.ReactNode;
  onSelect: () => void;
}

interface CommandPaletteProps {
  open: boolean;
  onClose: () => void;
  commands: PaletteCommand[];
}

export function CommandPalette({ open, onClose, commands }: CommandPaletteProps) {
  const [query, setQuery] = useState("");
  const [selectedIdx, setSelectedIdx] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return commands;
    return commands.filter((cmd) => {
      const hay = `${cmd.label} ${cmd.group} ${cmd.keywords ?? ""} ${cmd.hint ?? ""}`.toLowerCase();
      return q.split(/\s+/).every((part) => hay.includes(part));
    });
  }, [commands, query]);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setSelectedIdx(0);
    const t = window.setTimeout(() => inputRef.current?.focus(), 10);
    return () => window.clearTimeout(t);
  }, [open]);

  useEffect(() => {
    if (selectedIdx >= filtered.length) {
      setSelectedIdx(Math.max(0, filtered.length - 1));
    }
  }, [filtered.length, selectedIdx]);

  useEffect(() => {
    if (!open) return;
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        ev.stopPropagation();
        onClose();
      } else if (ev.key === "ArrowDown") {
        ev.preventDefault();
        setSelectedIdx((i) => (filtered.length === 0 ? 0 : (i + 1) % filtered.length));
      } else if (ev.key === "ArrowUp") {
        ev.preventDefault();
        setSelectedIdx((i) =>
          filtered.length === 0 ? 0 : (i - 1 + filtered.length) % filtered.length
        );
      } else if (ev.key === "Enter" && filtered[selectedIdx]) {
        ev.preventDefault();
        const cmd = filtered[selectedIdx];
        onClose();
        cmd.onSelect();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [open, filtered, selectedIdx, onClose]);

  if (!open) return null;

  const navItems = filtered.filter((c) => c.group === "Navigation");
  const actionItems = filtered.filter((c) => c.group === "Actions");

  const renderItem = (cmd: PaletteCommand) => {
    const idx = filtered.indexOf(cmd);
    return (
      <button
        key={cmd.id}
        type="button"
        data-testid={`cmdk-item-${cmd.id}`}
        className={`cmdk-item${idx === selectedIdx ? " selected" : ""}`}
        onMouseEnter={() => setSelectedIdx(idx)}
        onClick={() => {
          onClose();
          cmd.onSelect();
        }}
      >
        <span className="cmdk-item-left">
          {cmd.icon}
          <span>{cmd.label}</span>
        </span>
        {cmd.hint ? <span className="cmdk-item-hint">{cmd.hint}</span> : null}
      </button>
    );
  };

  return (
    <div
      className="cmdk-backdrop"
      data-testid="cmdk-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="cmdk-modal"
        data-testid="cmdk-modal"
        role="dialog"
        aria-modal="true"
        aria-label="Command Palette"
      >
        <div className="cmdk-header">
          <Search size={15} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
          <input
            ref={inputRef}
            data-testid="cmdk-input"
            className="cmdk-input"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Jump to view, pop out pane, toggle theme, or run diagnostics…"
          />
          <span className="ws-kbd">Esc</span>
        </div>
        <div className="cmdk-list">
          {filtered.length === 0 ? (
            <div style={{ padding: "18px 12px", color: "var(--text-muted)", fontSize: 12 }}>
              No matching views or commands.
            </div>
          ) : (
            <>
              {navItems.length > 0 ? (
                <>
                  <div className="cmdk-group-label">Views</div>
                  {navItems.map(renderItem)}
                </>
              ) : null}
              {actionItems.length > 0 ? (
                <>
                  <div className="cmdk-group-label">Actions</div>
                  {actionItems.map(renderItem)}
                </>
              ) : null}
            </>
          )}
        </div>
        <div className="cmdk-footer">
          <span>↑↓ Navigate · Enter Select</span>
          <span>Ctrl+K</span>
        </div>
      </div>
    </div>
  );
}

