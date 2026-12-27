import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  Activity,
  AlertTriangle,
  Check,
  Copy,
  Pause,
  Play,
  Plug,
  PlugZap,
  RefreshCw,
  RotateCcw,
  Search,
  Send,
  ShieldAlert,
  Trash2,
  Usb,
  WifiOff,
  X,
} from "lucide-react";
import { PaneShell } from "../components/PaneShell";
import {
  classifyLabError,
  computeLabKpis,
  filterLabFrames,
  formatHexPayload,
  formatLabLabel,
  formatLabTimestamp,
  formatPortBasename,
  parseLabScanPayload,
  scalePlotPoints,
  type LabConnectionState,
  type LabDirFilter,
  type LabDisplayMode,
  type LabFrame,
  type LabReading,
  type LabSamplePoint,
} from "../lab-helpers";

function clockLabel(d: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

export function LabBenchPane() {
  const [ports, setPorts] = useState<string[]>([]);
  const [usbDevices, setUsbDevices] = useState<string[]>([]);
  const [selectedPort, setSelectedPort] = useState("");
  const [baud, setBaud] = useState("115200");
  const [protocol, setProtocol] = useState<string | null>(null);
  const [connected, setConnected] = useState(false);

  const [readings, setReadings] = useState<LabReading[]>([]);
  const [samples, setSamples] = useState<LabSamplePoint[]>([]);
  const [frames, setFrames] = useState<LabFrame[]>([]);
  const [queuedFrames, setQueuedFrames] = useState<LabFrame[]>([]);
  const [latestTs, setLatestTs] = useState<string | null>(null);

  const [displayMode, setDisplayMode] = useState<LabDisplayMode>("text");
  const [showTimestamps, setShowTimestamps] = useState(true);
  const [paused, setPaused] = useState(false);
  const [filterQuery, setFilterQuery] = useState("");
  const [dirFilter, setDirFilter] = useState<LabDirFilter>("all");
  const [txInput, setTxInput] = useState("");
  const [txValidationErr, setTxValidationErr] = useState<string | null>(null);
  const [confirmClear, setConfirmClear] = useState(false);

  const [loading, setLoading] = useState(true);
  const [sending, setSending] = useState(false);
  const [offline, setOffline] = useState(false);
  const [offlineDetail, setOfflineDetail] = useState<string | null>(null);
  const [permissionError, setPermissionError] = useState<{ summary: string; detail: string } | null>(
    null
  );
  const [partialError, setPartialError] = useState<{ summary: string; detail: string } | null>(
    null
  );
  const [lastSynced, setLastSynced] = useState<Date | null>(null);
  const [copiedTarget, setCopiedTarget] = useState<string | null>(null);
  const [logScrolled, setLogScrolled] = useState(false);

  const filterInputRef = useRef<HTMLInputElement | null>(null);
  const txInputRef = useRef<HTMLInputElement | null>(null);
  const pausedRef = useRef(false);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    pausedRef.current = paused;
  }, [paused]);

  const showCopied = useCallback((target: string) => {
    setCopiedTarget(target);
    if (copyTimerRef.current != null) window.clearTimeout(copyTimerRef.current);
    copyTimerRef.current = window.setTimeout(() => setCopiedTarget(null), 1600);
  }, []);

  const copyNative = useCallback(
    async (target: string, text: string) => {
      try {
        await invoke("hud_clipboard_text", { text });
        showCopied(target);
      } catch (err) {
        setPartialError({
          summary: "Clipboard copy failed.",
          detail: String(err),
        });
      }
    },
    [showCopied]
  );

  const scanHardware = useCallback(async () => {
    setLoading(true);
    try {
      const res = await invoke<Record<string, unknown>>("hive_pane_action", {
        action: "lab_scan",
        args: {},
      });
      if (res && res.ok === false && res.error) {
        const classified = classifyLabError(res.error);
        if (classified.kind === "offline") {
          setOffline(true);
          setOfflineDetail(classified.detail);
          setPermissionError(null);
          setPartialError(null);
          return;
        }
        if (classified.kind === "permission_denied") {
          setOffline(false);
          setPermissionError({ summary: classified.summary, detail: classified.detail });
          setConnected(false);
          setLastSynced(new Date());
          return;
        }
        setPartialError({ summary: classified.summary, detail: classified.detail });
      }

      const snap = parseLabScanPayload(res);
      setOffline(false);
      setOfflineDetail(null);
      setLastSynced(new Date());

      if (snap.permissionError) {
        const classified = classifyLabError(snap.permissionError);
        setPermissionError({ summary: classified.summary, detail: classified.detail });
        setConnected(false);
      } else {
        setPermissionError(null);
      }

      setPorts(snap.serialPorts);
      setUsbDevices(snap.usbDevices);
      setProtocol(snap.protocol);
      setReadings(snap.readings);
      setSamples(snap.samples);
      setLatestTs(snap.latestTs);

      if (snap.frames.length > 0) {
        if (pausedRef.current) {
          setQueuedFrames((prev) => [...prev, ...snap.frames]);
        } else {
          setFrames(snap.frames);
        }
      } else if (snap.serialPorts.length === 0) {
        setFrames([]);
      }

      setSelectedPort((prev) => {
        if (prev && snap.serialPorts.includes(prev)) return prev;
        return snap.serialPorts[0] ?? "";
      });
      setConnected(snap.serialPorts.length > 0 && !snap.permissionError);

      if (snap.warnings.length > 0) {
        setPartialError({
          summary: snap.warnings[0],
          detail: snap.warnings.join("\n"),
        });
      } else {
        setPartialError(null);
      }
    } catch (err) {
      const classified = classifyLabError(err);
      if (classified.kind === "permission_denied") {
        setOffline(false);
        setPermissionError({ summary: classified.summary, detail: classified.detail });
        setConnected(false);
      } else {
        setOffline(true);
        setOfflineDetail(classified.detail);
        setPermissionError(null);
        setPartialError(null);
        setConnected(false);
      }
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void scanHardware();
  }, [scanHardware]);

  // Listen for live serial/telemetry updates via Tauri hud-update
  useEffect(() => {
    const unlisten = listen("hud-update", (ev) => {
      const raw = ev.payload as Record<string, unknown> | null;
      const p = ((raw?.payload as Record<string, unknown>) || raw || {}) as Record<string, unknown>;
      if (typeof p.payload === "string" || typeof p.line === "string") {
        const nextFrame: LabFrame = {
          id: `live-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
          ts: new Date().toISOString(),
          dir: p.dir === "TX" || p.dir === "ERR" || p.dir === "SYS" ? p.dir : "RX",
          port: typeof p.port === "string" ? p.port : selectedPort,
          payload: String(p.payload ?? p.line ?? ""),
        };
        if (pausedRef.current) {
          setQueuedFrames((prev) => [...prev, nextFrame]);
        } else {
          setFrames((prev) => [...prev, nextFrame].slice(-400));
        }
        setLatestTs(nextFrame.ts);
      }
    });
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, [selectedPort]);

  // Capture-phase keyboard handler: `/` focuses filter; `Escape` clears filter / cancels confirm
  // WITHOUT letting PaneShell hide the LabBench window!
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (confirmClear) {
          e.preventDefault();
          e.stopPropagation();
          e.stopImmediatePropagation();
          setConfirmClear(false);
          return;
        }
        const activeEl = document.activeElement as HTMLElement | null;
        if (
          activeEl === filterInputRef.current ||
          activeEl === txInputRef.current ||
          filterQuery.length > 0
        ) {
          e.preventDefault();
          e.stopPropagation();
          e.stopImmediatePropagation();
          if (filterQuery.length > 0) setFilterQuery("");
          activeEl?.blur?.();
          return;
        }
      }
      if (e.key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey) {
        const tag = (e.target as HTMLElement | null)?.tagName?.toLowerCase();
        if (tag === "input" || tag === "textarea" || tag === "select") return;
        e.preventDefault();
        if (filterInputRef.current && !filterInputRef.current.disabled) {
          filterInputRef.current.focus();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [confirmClear, filterQuery]);

  const sendSerialCommand = useCallback(
    async (rawCmd: string) => {
      const cmd = rawCmd.trim();
      if (!cmd) {
        setTxValidationErr("Command is required.");
        return;
      }
      if (!selectedPort || !connected) {
        setTxValidationErr("Connect to an available serial port first.");
        return;
      }
      setTxValidationErr(null);
      setSending(true);
      const txTs = new Date().toISOString();
      const txFrame: LabFrame = {
        id: `tx-${Date.now()}`,
        ts: txTs,
        dir: "TX",
        port: selectedPort,
        payload: cmd,
      };
      setFrames((prev) => [...prev, txFrame]);
      setTxInput("");

      try {
        const res = await invoke<Record<string, unknown>>("hive_pane_action", {
          action: "lab_serial",
          args: { port: selectedPort, baud: Number(baud) || 115200, cmd },
        });
        if (res && res.ok === false) {
          const classified = classifyLabError(res.error ?? "Serial command failed");
          if (classified.kind === "permission_denied") {
            setPermissionError({ summary: classified.summary, detail: classified.detail });
            setConnected(false);
          } else {
            setPartialError({ summary: classified.summary, detail: classified.detail });
          }
          setFrames((prev) => [
            ...prev,
            {
              id: `err-${Date.now()}`,
              ts: new Date().toISOString(),
              dir: "ERR",
              port: selectedPort,
              payload: String(res.error ?? "Serial transaction failed"),
            },
          ]);
          return;
        }
        const out = String(res?.output ?? "").trim();
        const rxTs = new Date().toISOString();
        setPartialError(null);
        setFrames((prev) => [
          ...prev,
          {
            id: `rx-${Date.now()}`,
            ts: rxTs,
            dir: "RX",
            port: selectedPort,
            payload: out || "(empty response)",
          },
        ]);
      } catch (err) {
        const classified = classifyLabError(err);
        if (classified.kind === "permission_denied") {
          setPermissionError({ summary: classified.summary, detail: classified.detail });
          setConnected(false);
        } else {
          setPartialError({ summary: classified.summary, detail: classified.detail });
        }
        setFrames((prev) => [
          ...prev,
          {
            id: `err-${Date.now()}`,
            ts: new Date().toISOString(),
            dir: "ERR",
            port: selectedPort,
            payload: classified.summary,
          },
        ]);
      } finally {
        setSending(false);
      }
    },
    [baud, connected, selectedPort]
  );

  const togglePause = useCallback(() => {
    setPaused((prev) => {
      if (prev && queuedFrames.length > 0) {
        setFrames((cur) => [...cur, ...queuedFrames].slice(-400));
        setQueuedFrames([]);
      }
      return !prev;
    });
  }, [queuedFrames]);

  const visibleFrames = useMemo(
    () => filterLabFrames(frames, filterQuery, dirFilter),
    [frames, filterQuery, dirFilter]
  );

  const telemetryLatestTs = useMemo(() => {
    let bestTs: string | null = null;
    let bestMs = -Infinity;
    for (const r of readings) {
      if (!r.ts) continue;
      const ms = Date.parse(r.ts);
      if (Number.isFinite(ms) && ms > bestMs) {
        bestMs = ms;
        bestTs = r.ts;
      }
    }
    return bestTs ?? latestTs;
  }, [readings, latestTs]);

  const kpis = useMemo(
    () => computeLabKpis(ports, usbDevices, frames, visibleFrames, telemetryLatestTs),
    [ports, usbDevices, frames, visibleFrames, telemetryLatestTs]
  );

  const plotGeom = useMemo(() => scalePlotPoints(samples, 320, 96, 16), [samples]);
  const hasActiveFilters = filterQuery.trim().length > 0 || dirFilter !== "all";

  const connState: LabConnectionState = offline
    ? "offline"
    : permissionError
      ? "permission_denied"
      : ports.length === 0
        ? "no_hardware"
        : connected
          ? "connected"
          : "standby";

  const shellStatus: "live" | "warn" | "error" | "idle" =
    connState === "offline" || connState === "permission_denied"
      ? "error"
      : partialError
        ? "warn"
        : connState === "connected"
          ? "live"
          : connState === "standby"
            ? "warn"
            : "idle";

  const shellStatusLabel =
    connState === "offline"
      ? "OFFLINE"
      : connState === "permission_denied"
        ? "NO ACCESS"
        : partialError
          ? "DEGRADED"
          : connState === "connected"
            ? "CONNECTED"
            : connState === "standby"
              ? "STANDBY"
              : "NO DEVICES";

  const shellSubtitle = offline
    ? "Lab bench backend unreachable"
    : lastSynced
      ? `Hardware & serial workbench · Synced ${clockLabel(lastSynced)}`
      : "Hardware & serial workbench";

  const controlsDisabled = offline || connState === "permission_denied";

  const formattedLogForCopy = useMemo(
    () =>
      visibleFrames
        .map((f) => {
          const t = formatLabTimestamp(f.ts).timeOnly;
          const body = displayMode === "hex" ? formatHexPayload(f.payload) : f.payload;
          return `[${t}] ${f.dir} ${formatPortBasename(f.port)}: ${body}`;
        })
        .join("\n"),
    [visibleFrames, displayMode]
  );

  const diagnosticsText = useMemo(
    () =>
      JSON.stringify(
        {
          state: connState,
          selected_port: selectedPort || null,
          baud: Number(baud),
          serial_ports: ports,
          usb_devices: usbDevices,
          frames_total: frames.length,
          readings_total: readings.length,
          permission_error: permissionError?.detail ?? null,
          partial_error: partialError?.detail ?? null,
        },
        null,
        2
      ),
    [connState, selectedPort, baud, ports, usbDevices, frames.length, readings.length, permissionError, partialError]
  );

  return (
    <PaneShell
      title="BUTTERSAUCE · LAB BENCH"
      subtitle={shellSubtitle}
      status={shellStatus}
      statusLabel={shellStatusLabel}
      headerActions={
        !offline ? (
          <div className="cd-header-actions">
            <button
              type="button"
              data-testid="lab-copy-log"
              className="act-btn"
              disabled={controlsDisabled || visibleFrames.length === 0}
              onClick={() => void copyNative("log", formattedLogForCopy)}
            >
              {copiedTarget === "log" ? <Check size={11} /> : <Copy size={11} />}
              <span>{copiedTarget === "log" ? "Copied Log" : "Copy Log"}</span>
            </button>
            <button
              type="button"
              data-testid="lab-copy-diag"
              className="act-btn"
              onClick={() => void copyNative("diag", diagnosticsText)}
            >
              {copiedTarget === "diag" ? <Check size={11} /> : <Copy size={11} />}
              <span>{copiedTarget === "diag" ? "Copied Diag" : "Copy Diag"}</span>
            </button>
            <button
              type="button"
              data-testid="lab-refresh-btn"
              className="act-btn"
              disabled={loading}
              onClick={() => void scanHardware()}
            >
              <RefreshCw size={11} className={loading ? "spin" : ""} />
              <span>Refresh</span>
            </button>
          </div>
        ) : undefined
      }
    >
      <div className="lab-workbench" data-testid="lab-workbench">
        {/* Top 5-Card Overview KPI Bar */}
        <section className="lab-kpi-bar" data-testid="lab-kpi-bar">
          <div className="lab-kpi-card" data-testid="lab-kpi-status">
            <div className="lab-kpi-top">
              <span className="lab-kpi-label">Link</span>
              <span
                className={`lab-kpi-val ${connState === "offline"
                    ? "muted"
                    : connState === "permission_denied"
                      ? "err"
                      : connState === "connected"
                        ? "ok"
                        : connState === "standby"
                          ? "warn"
                          : ""
                  }`}
              >
                {connState === "offline"
                  ? "—"
                  : connState === "permission_denied"
                    ? "No Access"
                    : connState === "connected"
                      ? "Connected"
                      : connState === "standby"
                        ? "Standby"
                        : "No Devices"}
              </span>
            </div>
            <div className="lab-kpi-sub">
              {offline
                ? "Unavailable"
                : connState === "permission_denied"
                  ? "Linux dialout group required"
                  : `${kpis.portCount} serial · ${kpis.usbCount} USB`}
            </div>
          </div>

          <div className="lab-kpi-card" data-testid="lab-kpi-port">
            <div className="lab-kpi-top">
              <span className="lab-kpi-label">Device</span>
              <span className={`lab-kpi-val ${offline || !selectedPort ? "muted" : "info"}`}>
                {offline ? "—" : formatPortBasename(selectedPort)}
              </span>
            </div>
            <div className="lab-kpi-sub">
              {offline ? "—" : selectedPort || "No serial port attached"}
            </div>
          </div>

          <div className="lab-kpi-card" data-testid="lab-kpi-baud">
            <div className="lab-kpi-top">
              <span className="lab-kpi-label">Config</span>
              <span className={`lab-kpi-val ${offline || !selectedPort ? "muted" : ""}`}>
                {offline || !selectedPort ? "—" : `${baud} bps`}
              </span>
            </div>
            <div className="lab-kpi-sub">
              {offline ? "—" : protocol ? formatLabLabel(protocol) : "UART Serial"}
            </div>
          </div>

          <div className="lab-kpi-card" data-testid="lab-kpi-frames">
            <div className="lab-kpi-top">
              <span className="lab-kpi-label">Frames</span>
              <span
                className={`lab-kpi-val ${controlsDisabled ? "muted" : kpis.errCount > 0 ? "warn" : ""
                  }`}
              >
                {controlsDisabled
                  ? "—"
                  : hasActiveFilters
                    ? `${kpis.visibleFrames} / ${kpis.totalFrames}`
                    : `${kpis.totalFrames}`}
              </span>
            </div>
            <div className="lab-kpi-sub">
              {controlsDisabled
                ? connState === "permission_denied"
                  ? "Access denied"
                  : "—"
                : kpis.totalFrames === 0
                  ? "No frames captured"
                  : `${kpis.rxCount} rx · ${kpis.txCount} tx · ${kpis.errCount} err`}
            </div>
          </div>

          <div className="lab-kpi-card" data-testid="lab-kpi-age">
            <div className="lab-kpi-top">
              <span className="lab-kpi-label">Telemetry</span>
              <span
                className={`lab-kpi-val ${controlsDisabled ? "muted" : kpis.stale ? "warn" : ""
                  }`}
              >
                {controlsDisabled ? "—" : kpis.latestAge}
              </span>
            </div>
            <div className="lab-kpi-sub res-kpi-sub-row">
              {controlsDisabled ? (
                <span>—</span>
              ) : kpis.stale ? (
                <>
                  <span>Reading delayed</span>
                  <span className="act-badge warn res-mini-badge" data-testid="lab-stale-tag">
                    STALE
                  </span>
                </>
              ) : readings.length > 0 ? (
                <span>{`${readings.length} channels active`}</span>
              ) : (
                <span>No live samples</span>
              )}
            </div>
          </div>
        </section>

        {/* Toolbar: Port/Baud Selects, Connect, Filter, Chips, Text/Hex/TS/Pause/Clear */}
        <section className="lab-toolbar" data-testid="lab-toolbar">
          <div className="lab-toolbar-left">
            <select
              data-testid="lab-port-select"
              className="act-select lab-port-select"
              aria-label="Serial port"
              disabled={offline || ports.length === 0}
              value={selectedPort}
              onChange={(e) => setSelectedPort(e.target.value)}
            >
              {offline || ports.length === 0 ? (
                <option value="">No Serial Ports</option>
              ) : (
                ports.map((p) => (
                  <option key={p} value={p}>
                    {p}
                  </option>
                ))
              )}
            </select>

            <select
              data-testid="lab-baud-select"
              className="act-select lab-baud-select"
              aria-label="Baud rate"
              disabled={controlsDisabled || ports.length === 0}
              value={baud}
              onChange={(e) => setBaud(e.target.value)}
            >
              {["9600", "57600", "115200", "921600"].map((b) => (
                <option key={b} value={b}>
                  {`${b} bps`}
                </option>
              ))}
            </select>

            <button
              type="button"
              data-testid="lab-connect-btn"
              className={`act-btn${connected ? "" : " primary"}`}
              disabled={controlsDisabled || !selectedPort}
              onClick={() => setConnected((c) => !c)}
            >
              {connected ? <PlugZap size={11} /> : <Plug size={11} />}
              <span>{connected ? "Disconnect" : "Connect"}</span>
            </button>

            <div className="act-search-wrap lab-filter-wrap">
              <Search size={12} className="act-search-icon" />
              <input
                ref={filterInputRef}
                type="text"
                data-testid="lab-filter-input"
                className="act-search-input"
                disabled={controlsDisabled}
                value={filterQuery}
                onChange={(e) => setFilterQuery(e.target.value)}
                placeholder="Filter… (/)"
              />
              {filterQuery.length > 0 && !controlsDisabled ? (
                <button
                  type="button"
                  data-testid="lab-filter-clear"
                  className="act-search-clear"
                  aria-label="Clear log filter"
                  onClick={() => {
                    setFilterQuery("");
                    filterInputRef.current?.focus();
                  }}
                >
                  <X size={11} />
                </button>
              ) : null}
            </div>

            <div className="act-chip-group" data-testid="lab-dir-chips">
              <button
                type="button"
                data-testid="lab-chip-all"
                className={`act-chip${!controlsDisabled && dirFilter === "all" ? " active" : ""}`}
                disabled={controlsDisabled}
                onClick={() => setDirFilter("all")}
              >
                <span>All</span>
                <span className="act-chip-count">{controlsDisabled ? "—" : kpis.totalFrames}</span>
              </button>
              <button
                type="button"
                data-testid="lab-chip-rx"
                className={`act-chip${!controlsDisabled && dirFilter === "RX" ? " active" : ""}`}
                disabled={controlsDisabled}
                onClick={() => setDirFilter("RX")}
              >
                <span>RX</span>
                <span className="act-chip-count">{controlsDisabled ? "—" : kpis.rxCount}</span>
              </button>
              <button
                type="button"
                data-testid="lab-chip-tx"
                className={`act-chip ok${!controlsDisabled && dirFilter === "TX" ? " active" : ""}`}
                disabled={controlsDisabled}
                onClick={() => setDirFilter("TX")}
              >
                <span>TX</span>
                <span className="act-chip-count">{controlsDisabled ? "—" : kpis.txCount}</span>
              </button>
              <button
                type="button"
                data-testid="lab-chip-err"
                className={`act-chip err${!controlsDisabled && dirFilter === "ERR" ? " active" : ""}`}
                disabled={controlsDisabled}
                onClick={() => setDirFilter("ERR")}
              >
                <span>ERR</span>
                <span className="act-chip-count">{controlsDisabled ? "—" : kpis.errCount}</span>
              </button>
            </div>
          </div>

          <div className="lab-toolbar-right">
            <div className="res-seg-group" data-testid="lab-display-toggle">
              <button
                type="button"
                data-testid="lab-mode-text"
                className={`res-seg-btn${!controlsDisabled && displayMode === "text" ? " active" : ""}`}
                disabled={controlsDisabled}
                onClick={() => setDisplayMode("text")}
              >
                <span>Text</span>
              </button>
              <button
                type="button"
                data-testid="lab-mode-hex"
                className={`res-seg-btn${!controlsDisabled && displayMode === "hex" ? " active" : ""}`}
                disabled={controlsDisabled}
                onClick={() => setDisplayMode("hex")}
              >
                <span>Hex</span>
              </button>
            </div>

            <button
              type="button"
              data-testid="lab-toggle-ts"
              className={`act-btn${!controlsDisabled && showTimestamps ? " primary" : ""}`}
              disabled={controlsDisabled}
              onClick={() => setShowTimestamps((v) => !v)}
            >
              <span>TS</span>
            </button>

            <button
              type="button"
              data-testid="lab-pause-btn"
              className={`act-btn${paused ? " primary" : ""}`}
              disabled={controlsDisabled}
              onClick={togglePause}
            >
              {paused ? <Play size={11} /> : <Pause size={11} />}
              <span>{paused ? `Resume${queuedFrames.length > 0 ? ` (+${queuedFrames.length})` : ""}` : "Pause"}</span>
            </button>

            <button
              type="button"
              data-testid="lab-clear-btn"
              className="act-btn"
              disabled={controlsDisabled || frames.length === 0}
              onClick={() => setConfirmClear(true)}
            >
              <Trash2 size={11} />
              <span>Clear</span>
            </button>
          </div>
        </section>

        {/* TX Serial Command Bar (wired strictly to real hive_pane_action lab_serial) */}
        <form
          className="lab-tx-bar"
          data-testid="lab-tx-form"
          onSubmit={(e) => {
            e.preventDefault();
            void sendSerialCommand(txInput);
          }}
        >
          <div className="res-query-input-wrap lab-tx-input-wrap">
            <Usb size={13} className="res-input-icon" />
            <input
              ref={txInputRef}
              type="text"
              data-testid="lab-tx-input"
              className="res-query-input"
              disabled={controlsDisabled || !connected || sending}
              value={txInput}
              onChange={(e) => {
                setTxInput(e.target.value);
                if (txValidationErr) setTxValidationErr(null);
              }}
              placeholder={
                connected
                  ? `Send AT / OBD / UART command to ${selectedPort} @ ${baud} bps…`
                  : "Connect to a serial port to transmit commands"
              }
            />
            {txInput.length > 0 && connected ? (
              <button
                type="button"
                data-testid="lab-tx-clear"
                className="res-clear-btn"
                aria-label="Clear command"
                onClick={() => {
                  setTxInput("");
                  setTxValidationErr(null);
                  txInputRef.current?.focus();
                }}
              >
                <X size={11} />
              </button>
            ) : null}
          </div>
          <button
            type="submit"
            data-testid="lab-tx-send"
            className="act-btn primary lab-tx-btn"
            disabled={controlsDisabled || !connected || sending}
          >
            <Send size={11} />
            <span>{sending ? "Sending…" : "Send TX"}</span>
          </button>
        </form>

        {txValidationErr ? (
          <div className="res-inline-alert err" data-testid="lab-tx-error" role="alert">
            <AlertTriangle size={13} />
            <span>{txValidationErr}</span>
          </div>
        ) : null}

        {confirmClear ? (
          <div className="cd-confirm-bar" data-testid="lab-clear-confirm" role="alert">
            <div className="cd-confirm-text">
              <AlertTriangle size={13} />
              <span>Clear all captured serial frames from this session?</span>
            </div>
            <div className="cd-confirm-actions">
              <button
                type="button"
                data-testid="lab-clear-yes"
                className="act-btn life-btn-danger"
                onClick={() => {
                  setFrames([]);
                  setQueuedFrames([]);
                  setConfirmClear(false);
                }}
              >
                Confirm Clear
              </button>
              <button
                type="button"
                data-testid="lab-clear-cancel"
                className="act-btn"
                onClick={() => setConfirmClear(false)}
              >
                Cancel
              </button>
            </div>
          </div>
        ) : null}

        {!offline && !permissionError && partialError ? (
          <div className="res-partial-banner" data-testid="lab-partial-error" role="alert">
            <div className="res-partial-left">
              <AlertTriangle size={14} />
              <span>{partialError.summary}</span>
            </div>
            <div className="res-partial-actions">
              <details className="act-details res-inline-details">
                <summary>Diagnostics</summary>
                <pre>{partialError.detail}</pre>
              </details>
              <button
                type="button"
                data-testid="lab-partial-retry"
                className="act-btn primary"
                onClick={() => void scanHardware()}
              >
                Retry
              </button>
              <button
                type="button"
                data-testid="lab-partial-dismiss"
                className="act-btn"
                onClick={() => setPartialError(null)}
              >
                Dismiss
              </button>
            </div>
          </div>
        ) : null}

        {/* Main Workspace: Offline | Permission Denied | No Hardware | Split Workbench */}
        {offline ? (
          <div className="res-center-stage" data-testid="lab-offline-panel">
            <div className="res-empty-card">
              <WifiOff size={26} className="res-empty-icon err" />
              <div className="res-empty-title">Lab Bench Offline</div>
              <div className="res-empty-body">
                Could not reach the local Hive hardware service. Verify that buttersauce-hive is running
                and retry.
              </div>
              <button
                type="button"
                data-testid="lab-retry-connection"
                className="act-btn primary"
                onClick={() => void scanHardware()}
              >
                <RefreshCw size={12} />
                <span>Retry Connection</span>
              </button>
              <details className="act-details res-offline-details" data-testid="lab-offline-details">
                <summary>Technical Diagnostics</summary>
                <pre>{offlineDetail || "Connection refused on local Hive endpoint."}</pre>
              </details>
            </div>
          </div>
        ) : permissionError ? (
          <div className="res-center-stage" data-testid="lab-permission-panel">
            <div className="res-empty-card cd-boundary-card">
              <ShieldAlert size={26} className="res-empty-icon err" />
              <div className="res-empty-title">Serial Permission Denied (EACCES)</div>
              <div className="res-empty-body" data-testid="lab-permission-msg">
                {permissionError.summary}
              </div>
              <div className="lab-perm-hint">sudo usermod -aG dialout $USER</div>
              <button
                type="button"
                data-testid="lab-permission-retry"
                className="act-btn primary"
                onClick={() => void scanHardware()}
              >
                <RefreshCw size={12} />
                <span>Rescan Hardware</span>
              </button>
              <details className="act-details res-offline-details">
                <summary>Permission Diagnostics</summary>
                <pre>{permissionError.detail}</pre>
              </details>
            </div>
          </div>
        ) : connState === "no_hardware" ? (
          <div className="res-center-stage" data-testid="lab-no-hardware-panel">
            <div className="res-empty-card">
              <Usb size={26} className="res-empty-icon" />
              <div className="res-empty-title">No Serial Hardware Detected</div>
              <div className="res-empty-body">
                0 ttyUSB or ttyACM devices found in /dev. Connect a UART adapter, MCU dev board, or
                OBD-II interface and rescan.
              </div>
              <button
                type="button"
                data-testid="lab-rescan-btn"
                className="act-btn primary"
                onClick={() => void scanHardware()}
              >
                <RefreshCw size={12} />
                <span>Rescan Ports</span>
              </button>
            </div>
          </div>
        ) : (
          <div className="lab-workspace" data-testid="lab-workspace">
            {/* Left Telemetry + Plot + USB Bus Column */}
            <aside className="lab-left-col" data-testid="lab-telemetry-col">
              {/* Real Telemetry Signal Plot (Flat Empty Calibration Grid when 0 samples) */}
              <div className="lab-card lab-plot-card" data-testid="lab-plot-card">
                <div className="lab-card-head">
                  <span className="lab-card-title">
                    <Activity size={12} /> Signal Trace
                  </span>
                  <span className="lab-card-meta">
                    {plotGeom
                      ? `${plotGeom.latest} (${plotGeom.min}–${plotGeom.max})`
                      : "No live samples"}
                  </span>
                </div>
                <div className="lab-plot-box">
                  <svg
                    viewBox="0 0 320 96"
                    preserveAspectRatio="xMidYMid meet"
                    className="lab-plot-svg"
                    role="img"
                    aria-label={plotGeom ? "Live numeric telemetry trace" : "Empty calibration grid"}
                  >
                    <line x1="12" y1="24" x2="308" y2="24" className="lab-grid-line" />
                    <line x1="12" y1="48" x2="308" y2="48" className="lab-grid-line" />
                    <line x1="12" y1="72" x2="308" y2="72" className="lab-grid-line" />
                    {plotGeom ? (
                      <polyline
                        fill="none"
                        stroke="#38bdf8"
                        strokeWidth="1.75"
                        strokeLinejoin="round"
                        strokeLinecap="round"
                        points={plotGeom.polyline}
                      />
                    ) : (
                      <text x="160" y="52" textAnchor="middle" className="lab-plot-empty-text">
                        No live samples
                      </text>
                    )}
                  </svg>
                </div>
              </div>

              {/* Real Numeric Readings Table */}
              <div className="lab-card lab-readings-card" data-testid="lab-readings-card">
                <div className="lab-card-head">
                  <span className="lab-card-title">Telemetry Channels</span>
                  <span className="lab-card-meta">{`${readings.length}`}</span>
                </div>
                {readings.length === 0 ? (
                  <div className="lab-empty-sub">No numeric channel readings returned.</div>
                ) : (
                  <div className="lab-readings-list hud-scroll">
                    {readings.map((r) => (
                      <div key={r.id} className="lab-reading-row">
                        <span className="lab-reading-name">{r.label}</span>
                        <span className="lab-reading-val">
                          {r.value != null ? `${r.value}${r.unit ? ` ${r.unit}` : ""}` : "—"}
                        </span>
                        <span className="lab-reading-age">{formatLabTimestamp(r.ts).age}</span>
                      </div>
                    ))}
                  </div>
                )}
              </div>

              {/* Real USB Bus Devices */}
              <div className="lab-card lab-usb-card" data-testid="lab-usb-card">
                <div className="lab-card-head">
                  <span className="lab-card-title">USB Bus Devices</span>
                  <span className="lab-card-meta">{`${usbDevices.length}`}</span>
                </div>
                {usbDevices.length === 0 ? (
                  <div className="lab-empty-sub">No USB bus devices reported.</div>
                ) : (
                  <div className="lab-usb-list hud-scroll">
                    {usbDevices.map((u, i) => (
                      <div key={i} className="lab-usb-row">
                        {u}
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </aside>

            {/* Right Framed Serial Frame Console */}
            <section className="lab-console" data-testid="lab-console">
              <div className="lab-console-head">
                <span className="lab-card-title">Serial Frame Log</span>
                <div className="lab-console-head-right">
                  {hasActiveFilters ? (
                    <span className="res-visible-pill" data-testid="lab-visible-count">
                      {`Showing ${kpis.visibleFrames} / ${kpis.totalFrames}`}
                    </span>
                  ) : null}
                  {hasActiveFilters && visibleFrames.length > 0 ? (
                    <button
                      type="button"
                      data-testid="lab-reset-filters"
                      className="act-btn"
                      onClick={() => {
                        setFilterQuery("");
                        setDirFilter("all");
                      }}
                    >
                      <RotateCcw size={11} />
                      <span>Reset</span>
                    </button>
                  ) : null}
                  <span className="lab-card-meta">
                    {displayMode === "hex" ? "HEX + ASCII" : "UTF-8 TEXT"}
                  </span>
                </div>
              </div>

              {visibleFrames.length === 0 ? (
                <div className="lab-console-empty" data-testid="lab-nomatch-panel">
                  <div className="res-empty-card">
                    <Search size={22} className="res-empty-icon" />
                    <div className="res-empty-title">
                      {hasActiveFilters ? "No Matching Frames" : "Console Ready"}
                    </div>
                    <div className="res-empty-body">
                      {hasActiveFilters
                        ? "Adjust or reset your log filter or direction chip to view captured frames."
                        : "Send a serial command above or wait for incoming frames on the connected port."}
                    </div>
                    {hasActiveFilters ? (
                      <button
                        type="button"
                        data-testid="lab-empty-reset"
                        className="act-btn primary"
                        onClick={() => {
                          setFilterQuery("");
                          setDirFilter("all");
                        }}
                      >
                        <RotateCcw size={12} />
                        <span>Reset Filters</span>
                      </button>
                    ) : null}
                  </div>
                </div>
              ) : (
                <div className={`lab-log-wrap${logScrolled ? " scrolled" : ""}`}>
                  <div
                    className="lab-log-scroll hud-scroll"
                    data-testid="lab-log-scroll"
                    onScroll={(e) => setLogScrolled(e.currentTarget.scrollTop > 4)}
                  >
                    <div className="lab-log-inner">
                      {visibleFrames.map((f) => {
                        const tm = formatLabTimestamp(f.ts);
                        const dirCls =
                          f.dir === "TX"
                            ? "ok"
                            : f.dir === "ERR"
                              ? "err"
                              : f.dir === "RX"
                                ? "info"
                                : "";
                        return (
                          <div key={f.id} className={`lab-log-line dir-${f.dir.toLowerCase()}`}>
                            {showTimestamps ? (
                              <span className="lab-log-ts">{tm.timeOnly}</span>
                            ) : null}
                            <span className={`act-badge ${dirCls} lab-dir-badge`}>{f.dir}</span>
                            <span className="lab-log-payload">
                              {displayMode === "hex" ? formatHexPayload(f.payload) : f.payload}
                            </span>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                </div>
              )}
            </section>
          </div>
        )}
      </div>
    </PaneShell>
  );
}
