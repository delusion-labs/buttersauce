import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  Activity,
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Check,
  Copy,
  List,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  Search,
  Table2,
  WifiOff,
  X,
} from "lucide-react";
import { PaneShell, type PaneStatus } from "../components/PaneShell";
import {
  classifyTurnStatus,
  collectRouteOptions,
  computeActivityStats,
  computeLatencyBreakdown,
  countFailedModelAttempts,
  filterAndSortTurns,
  formatActivityLabel,
  formatClockAndAge,
  formatDurationMs,
  formatToolDisplayName,
  parseTurnTraceRecord,
  parseTurnTraceRecords,
  sanitizeActivityError,
  type ActivitySortKey,
  type SortDir,
  type TurnStatusFilter,
  type TurnTraceItem,
} from "../activity-helpers";

type ViewMode = "timeline" | "table";

function nowClock(): string {
  return new Date().toLocaleTimeString("en-GB", { hour12: false });
}

export function ActivityPane() {
  const searchRef = useRef<HTMLInputElement | null>(null);
  const pausedRef = useRef(false);

  const [turns, setTurns] = useState<TurnTraceItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [offline, setOffline] = useState(false);
  const [offlineDiag, setOfflineDiag] = useState("");
  const [partialErr, setPartialErr] = useState<{ summary: string; detail: string } | null>(null);
  const [lastSyncTs, setLastSyncTs] = useState("—");

  const [viewMode, setViewMode] = useState<ViewMode>("timeline");
  const [paused, setPaused] = useState(false);
  const [queuedCount, setQueuedCount] = useState(0);

  const [statusFilter, setStatusFilter] = useState<TurnStatusFilter>("all");
  const [routeFilter, setRouteFilter] = useState<string>("all");
  const [searchQuery, setSearchQuery] = useState("");
  const [sortKey, setSortKey] = useState<ActivitySortKey>("ts");
  const [sortDir, setSortDir] = useState<SortDir>("desc");

  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [copiedKey, setCopiedKey] = useState<"id" | "json" | null>(null);

  useEffect(() => {
    pausedRef.current = paused;
  }, [paused]);

  const fetchTurns = useCallback(async (manual = false) => {
    if (manual) setRefreshing(true);
    try {
      const res = await invoke<{ ok?: boolean; turns?: unknown[]; error?: string }>(
        "hive_turn_log",
        { limit: 100 }
      );
      if (res && res.ok === false) {
        throw new Error(res.error || "turn log query failed");
      }
      const parsed = parseTurnTraceRecords(res?.turns);
      setTurns(parsed);
      setOffline(false);
      setOfflineDiag("");
      setQueuedCount(0);
      setLastSyncTs(nowClock());
      if (manual) setPartialErr(null);
    } catch (e) {
      const err = sanitizeActivityError(e);
      setTurns((prev) => {
        if (prev.length === 0) {
          setOffline(true);
          setOfflineDiag(err.detail);
        } else {
          setPartialErr(err);
        }
        return prev;
      });
    } finally {
      setLoading(false);
      if (manual) setRefreshing(false);
    }
  }, []);

  const refreshSelectedDetail = useCallback(async (turnId: string) => {
    setDetailLoading(true);
    try {
      const res = await invoke<{ ok?: boolean; turn?: unknown; error?: string }>(
        "hive_turn_detail",
        { turnId }
      );
      if (res && res.ok === false) {
        throw new Error(res.error || "turn detail query failed");
      }
      const parsed = parseTurnTraceRecord(res?.turn);
      if (parsed) {
        setTurns((prev) => prev.map((t) => (t.turn_id === parsed.turn_id ? parsed : t)));
        setPartialErr(null);
      }
    } catch (e) {
      setPartialErr(sanitizeActivityError(e));
    } finally {
      setDetailLoading(false);
    }
  }, []);

  useEffect(() => {
    void fetchTurns(false);
    const timer = setInterval(() => {
      if (!pausedRef.current) {
        void fetchTurns(false);
      }
    }, 5000);

    const unlistenCore = listen<Record<string, unknown>>("buttersauce-core", (ev) => {
      const raw = ev.payload || {};
      const data = (raw.data && typeof raw.data === "object" ? raw.data : raw) as Record<
        string,
        unknown
      >;
      const ety = String(data.type || raw.type || "");
      const traceKind = String((data.trace as Record<string, unknown> | undefined)?.kind || "");
      const isTurnEvent =
        ety === "TurnComplete" ||
        (ety === "CognitiveTrace" && (traceKind === "speak" || traceKind === "tool_result"));
      if (!isTurnEvent) return;
      if (pausedRef.current) {
        setQueuedCount((n) => n + 1);
      } else {
        void fetchTurns(false);
      }
    });

    return () => {
      clearInterval(timer);
      void unlistenCore.then((fn) => fn());
    };
  }, [fetchTurns]);

  // Keyboard shortcuts: `/` focuses search; `Esc` closes inspector first before PaneShell closes window.
  useEffect(() => {
    const onKeyDown = (ev: KeyboardEvent) => {
      const tag = (ev.target as HTMLElement | null)?.tagName;
      const inInput = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
      if (ev.key === "/" && !inInput && !offline) {
        ev.preventDefault();
        searchRef.current?.focus();
        return;
      }
      if (ev.key === "Escape" && selectedId !== null) {
        ev.preventDefault();
        ev.stopPropagation();
        ev.stopImmediatePropagation();
        setSelectedId(null);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [selectedId, offline]);

  const routeOptions = useMemo(() => collectRouteOptions(turns), [turns]);

  const visibleTurns = useMemo(
    () =>
      filterAndSortTurns(turns, {
        status: statusFilter,
        route: routeFilter,
        query: searchQuery,
        // Timeline stays strictly chronological (newest-first); Table owns interactive column sorting.
        sortKey: viewMode === "timeline" ? "ts" : sortKey,
        sortDir: viewMode === "timeline" ? "desc" : sortDir,
      }),
    [turns, statusFilter, routeFilter, searchQuery, viewMode, sortKey, sortDir]
  );

  const stats = useMemo(() => computeActivityStats(turns, visibleTurns), [turns, visibleTurns]);

  const selectedTurn = useMemo(
    () => turns.find((t) => t.turn_id === selectedId) ?? null,
    [turns, selectedId]
  );

  const filtersActive =
    statusFilter !== "all" || routeFilter !== "all" || searchQuery.trim().length > 0;

  function resetFilters() {
    setStatusFilter("all");
    setRouteFilter("all");
    setSearchQuery("");
  }

  function toggleSort(key: ActivitySortKey) {
    if (sortKey === key) {
      setSortDir((d) => (d === "desc" ? "asc" : "desc"));
    } else {
      setSortKey(key);
      setSortDir(key === "ts" || key === "elapsed_ms" || key === "tools" ? "desc" : "asc");
    }
  }

  function selectTurn(turn: TurnTraceItem) {
    setSelectedId(turn.turn_id);
    void refreshSelectedDetail(turn.turn_id);
  }

  async function togglePause() {
    const next = !paused;
    setPaused(next);
    if (!next) {
      setQueuedCount(0);
      await fetchTurns(true);
    }
  }

  async function copyNative(kind: "id" | "json", text: string) {
    try {
      await invoke("hud_clipboard_text", { text });
      setCopiedKey(kind);
      setTimeout(() => setCopiedKey(null), 1600);
    } catch (e) {
      setPartialErr(sanitizeActivityError(e));
    }
  }

  const paneStatus: PaneStatus = offline
    ? "error"
    : partialErr
      ? "warn"
      : paused
        ? "warn"
        : "live";

  const paneStatusLabel = offline
    ? "OFFLINE"
    : partialErr
      ? "DEGRADED"
      : paused
        ? queuedCount > 0
          ? `PAUSED (+${queuedCount})`
          : "PAUSED"
        : "LIVE";

  const paneSubtitle = offline
    ? "Hive turn log unreachable"
    : loading
      ? "Loading persisted turn traces…"
      : filtersActive
        ? `Showing ${stats.visibleTurns} of ${stats.totalTurns} turns`
        : "Execution audit trail";

  const latencyBreakdown = selectedTurn ? computeLatencyBreakdown(selectedTurn) : null;
  const selectedTime = selectedTurn ? formatClockAndAge(selectedTurn.ts) : null;
  const selectedFailedModels = selectedTurn ? countFailedModelAttempts(selectedTurn) : 0;

  return (
    <PaneShell
      title="BUTTERSAUCE · ACTIVITY"
      subtitle={paneSubtitle}
      status={paneStatus}
      statusLabel={paneStatusLabel}
      headerActions={
        <div className="act-header-controls" data-testid="act-header-controls">
          <div
            className={`act-seg-group${offline ? " disabled" : ""}`}
            role="tablist"
            aria-label="Activity view mode"
          >
            <button
              type="button"
              role="tab"
              aria-selected={viewMode === "timeline"}
              data-testid="act-view-timeline"
              className={`act-seg-btn${viewMode === "timeline" ? " active" : ""}`}
              disabled={offline}
              onClick={() => setViewMode("timeline")}
            >
              <List size={12} />
              <span>Timeline</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={viewMode === "table"}
              data-testid="act-view-table"
              className={`act-seg-btn${viewMode === "table" ? " active" : ""}`}
              disabled={offline}
              onClick={() => setViewMode("table")}
            >
              <Table2 size={12} />
              <span>Table</span>
            </button>
          </div>

          {!offline ? (
            <button
              type="button"
              data-testid="act-pause-btn"
              className={`act-btn compact ${paused ? "warn" : ""}`}
              onClick={() => void togglePause()}
            >
              {paused ? <Play size={11} /> : <Pause size={11} />}
              <span>
                {paused ? (queuedCount > 0 ? `Resume (+${queuedCount})` : "Resume") : "Pause"}
              </span>
            </button>
          ) : null}

          {!offline ? (
            <button
              type="button"
              data-testid="act-refresh-btn"
              className="act-btn compact"
              disabled={refreshing}
              onClick={() => void fetchTurns(true)}
            >
              <RefreshCw size={11} />
              <span>{refreshing ? "Syncing…" : "Refresh"}</span>
            </button>
          ) : null}
        </div>
      }
    >
      <div className="act-workbench" data-testid="act-workbench">
        {/* Overview KPI Bar */}
        <div className="act-kpi-bar" data-testid="act-kpi-bar">
          <div className="act-kpi-card" data-testid="act-kpi-turns">
            <div className="act-kpi-top">
              <span className="act-kpi-label">Turns</span>
              <span className="act-kpi-val">
                {offline
                  ? "—"
                  : filtersActive
                    ? `${stats.visibleTurns} / ${stats.totalTurns}`
                    : `${stats.totalTurns}`}
              </span>
            </div>
            <div className="act-kpi-sub">
              {offline ? "Unavailable" : filtersActive ? "Filtered view" : "Persisted audit log"}
            </div>
          </div>

          <div className="act-kpi-card" data-testid="act-kpi-outcome">
            <div className="act-kpi-top">
              <span className="act-kpi-label">Succeeded</span>
              <span
                className={`act-kpi-val ${offline || stats.visibleTurns === 0
                    ? ""
                    : stats.visibleFailedCount > 0
                      ? "warn"
                      : "ok"
                  }`}
              >
                {offline ? "—" : `${stats.visibleSucceededCount}`}
              </span>
            </div>
            <div className="act-kpi-sub">
              {offline ? "—" : `${stats.visibleFailedCount} failed / error`}
            </div>
          </div>

          <div className="act-kpi-card" data-testid="act-kpi-tools">
            <div className="act-kpi-top">
              <span className="act-kpi-label">Tool Calls</span>
              <span className="act-kpi-val">
                {offline ? "—" : `${stats.toolCallsOk + stats.toolCallsFailed}`}
              </span>
            </div>
            <div className="act-kpi-sub">
              {offline ? "—" : `${stats.toolCallsOk} ok · ${stats.toolCallsFailed} failed`}
            </div>
          </div>

          <div className="act-kpi-card" data-testid="act-kpi-latency">
            <div className="act-kpi-top">
              <span className="act-kpi-label">Median Latency</span>
              <span className="act-kpi-val">
                {offline ? "—" : formatDurationMs(stats.medianLatencyMs)}
              </span>
            </div>
            <div className="act-kpi-sub">
              {offline ? "—" : `P95 ${formatDurationMs(stats.p95LatencyMs)}`}
            </div>
          </div>

          <div className="act-kpi-card" data-testid="act-kpi-stream">
            <div className="act-kpi-top">
              <span className="act-kpi-label">Stream</span>
              <span
                className={`act-kpi-val ${offline ? "err" : paused ? "warn" : "ok"
                  }`}
              >
                {offline ? "Offline" : paused ? "Paused" : "Active"}
              </span>
            </div>
            <div className="act-kpi-sub" data-testid="act-stream-sub">
              {offline
                ? "Awaiting reconnect"
                : paused
                  ? queuedCount > 0
                    ? `+${queuedCount} queued · click Resume`
                    : "0 queued · frozen for inspection"
                  : `Synced ${lastSyncTs}`}
            </div>
          </div>
        </div>

        {/* Filter Toolbar */}
        <div className="act-toolbar" data-testid="act-toolbar">
          <div className="act-toolbar-left">
            <div className={`act-search-wrap${offline ? " disabled" : ""}`}>
              <Search size={13} className="act-search-icon" />
              <input
                ref={searchRef}
                data-testid="act-search-input"
                className="act-search-input"
                value={searchQuery}
                disabled={offline}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder="Search turns, models, tools… (/)"
                aria-label="Search turns"
              />
              {searchQuery && !offline ? (
                <button
                  type="button"
                  data-testid="act-search-clear"
                  className="act-search-clear"
                  onClick={() => setSearchQuery("")}
                  aria-label="Clear search"
                >
                  <X size={12} />
                </button>
              ) : null}
            </div>

            <div className="act-chip-group" data-testid="act-status-chips">
              <button
                type="button"
                data-testid="act-chip-all"
                className={`act-chip${statusFilter === "all" ? " active" : ""}`}
                disabled={offline}
                onClick={() => setStatusFilter("all")}
              >
                <span>All</span>
                <span className="act-chip-count">{offline ? "—" : stats.totalTurns}</span>
              </button>
              <button
                type="button"
                data-testid="act-chip-succeeded"
                className={`act-chip ok${statusFilter === "succeeded" ? " active" : ""}`}
                disabled={offline}
                onClick={() => setStatusFilter("succeeded")}
              >
                <span>Succeeded</span>
                <span className="act-chip-count">{offline ? "—" : stats.succeededCount}</span>
              </button>
              <button
                type="button"
                data-testid="act-chip-failed"
                className={`act-chip err${statusFilter === "failed" ? " active" : ""}`}
                disabled={offline}
                onClick={() => setStatusFilter("failed")}
              >
                <span>Failed</span>
                <span className="act-chip-count">{offline ? "—" : stats.failedCount}</span>
              </button>
              <button
                type="button"
                data-testid="act-chip-tools"
                className={`act-chip${statusFilter === "tools" ? " active" : ""}`}
                disabled={offline}
                onClick={() => setStatusFilter("tools")}
              >
                <span>Tool Turns</span>
                <span className="act-chip-count">{offline ? "—" : stats.toolTurnsCount}</span>
              </button>
            </div>
          </div>

          <div className="act-toolbar-right">
            <select
              data-testid="act-route-select"
              className="act-select"
              value={routeFilter}
              disabled={offline}
              onChange={(e) => setRouteFilter(e.target.value)}
              aria-label="Filter by route"
            >
              <option value="all">{`All Routes (${offline ? 0 : turns.length})`}</option>
              {routeOptions.map((opt) => (
                <option key={opt.value} value={opt.value}>
                  {opt.label}
                </option>
              ))}
            </select>

            {filtersActive && !offline ? (
              <button
                type="button"
                data-testid="act-reset-filters"
                className="act-btn"
                onClick={resetFilters}
              >
                <RotateCcw size={12} />
                <span>Reset</span>
              </button>
            ) : null}
          </div>
        </div>

        {/* Partial Error Banner (shown only when list stays live while detail/refresh fails) */}
        {!offline && partialErr ? (
          <div className="act-partial-banner" data-testid="act-partial-banner" role="alert">
            <div className="act-partial-left">
              <AlertTriangle size={14} style={{ flexShrink: 0 }} />
              <span className="act-partial-text" title={partialErr.summary}>
                {partialErr.summary}
              </span>
            </div>
            <div className="act-partial-actions">
              <details className="act-details" style={{ width: "auto" }}>
                <summary>Diagnostics</summary>
                <pre>{partialErr.detail}</pre>
              </details>
              <button
                type="button"
                data-testid="act-partial-retry"
                className="act-btn compact primary"
                onClick={() => {
                  if (selectedId) void refreshSelectedDetail(selectedId);
                  else void fetchTurns(true);
                }}
              >
                Retry
              </button>
              <button
                type="button"
                data-testid="act-partial-dismiss"
                className="act-btn compact"
                onClick={() => setPartialErr(null)}
              >
                Dismiss
              </button>
            </div>
          </div>
        ) : null}

        {/* Main Content Area: Offline | Empty | Timeline / Table + Inspector */}
        {offline ? (
          <div className="act-main-panel">
            <div className="act-center-state" data-testid="act-offline-panel" role="status">
              <div className="act-state-card">
                <WifiOff size={26} color="#f87171" />
                <div className="act-state-title">Activity Feed Offline</div>
                <div className="act-state-sub">
                  Could not load persisted turn traces from the local Hive service. Verify that
                  buttersauce-hive is running and retry.
                </div>
                <button
                  type="button"
                  data-testid="act-offline-retry"
                  className="act-btn primary"
                  disabled={refreshing}
                  onClick={() => void fetchTurns(true)}
                >
                  <RefreshCw size={12} />
                  <span>{refreshing ? "Retrying…" : "Retry Connection"}</span>
                </button>
                <details className="act-details">
                  <summary>Technical Diagnostics</summary>
                  <pre>{offlineDiag || "No response from Hive turn-log endpoint."}</pre>
                </details>
              </div>
            </div>
          </div>
        ) : (
          <div
            className={`act-workspace${selectedTurn ? " with-inspector" : ""}`}
            data-testid="act-workspace"
          >
            <div className="act-main-panel" data-testid="act-main-panel">
              {visibleTurns.length === 0 ? (
                <div className="act-center-state" data-testid="act-empty-state">
                  <div className="act-state-card">
                    <Activity size={24} color="#5b8def" />
                    <div className="act-state-title">
                      {turns.length > 0 && filtersActive
                        ? "No Matching Turns"
                        : "No Persisted Turns Yet"}
                    </div>
                    <div className="act-state-sub">
                      {filtersActive
                        ? "Adjust or reset your search, status filter, or route filter to view persisted turns."
                        : "Turns executed through BUTTERSAUCE Deck, voice, or API will appear here with full model and tool execution traces."}
                    </div>
                    {filtersActive ? (
                      <button
                        type="button"
                        data-testid="act-empty-reset"
                        className="act-btn primary"
                        onClick={resetFilters}
                      >
                        <RotateCcw size={12} />
                        <span>Reset Filters</span>
                      </button>
                    ) : null}
                  </div>
                </div>
              ) : viewMode === "timeline" ? (
                <div className="act-list-scroll hud-scroll" data-testid="act-timeline-list">
                  {visibleTurns.map((t) => {
                    const st = classifyTurnStatus(t);
                    const failedModels = countFailedModelAttempts(t);
                    const failedTools = t.tool_calls.filter((c) => !c.ok).length;
                    const tm = formatClockAndAge(t.ts);
                    const isSelected = t.turn_id === selectedId;
                    return (
                      <button
                        key={t.turn_id}
                        type="button"
                        data-testid={`act-turn-row-${t.turn_id}`}
                        className={`act-turn-row${st === "failed" ? " failed" : ""}${isSelected ? " selected" : ""
                          }`}
                        onClick={() => selectTurn(t)}
                      >
                        <div className="act-row-top">
                          <div className="act-row-badges">
                            <span className={`act-badge ${st === "failed" ? "err" : "ok"}`}>
                              {st === "failed" ? "Failed" : "Succeeded"}
                            </span>
                            <span className="act-badge info">{formatActivityLabel(t.route)}</span>
                            <span className="act-badge mono">{t.role_model || "—"}</span>
                            {failedModels > 0 ? (
                              <span
                                className="act-badge warn"
                                data-testid={`act-retry-badge-${t.turn_id}`}
                              >
                                {`${failedModels} ${failedModels === 1 ? "retry" : "retries"}`}
                              </span>
                            ) : null}
                            {t.tool_calls.length > 0 ? (
                              <span
                                className={`act-badge ${failedTools > 0 ? "warn" : ""}`}
                              >
                                {`${t.tool_calls.length} ${t.tool_calls.length === 1 ? "tool" : "tools"
                                  }${failedTools > 0 ? ` (${failedTools} err)` : ""}`}
                              </span>
                            ) : null}
                          </div>
                          <div className="act-row-meta">
                            <span>{formatDurationMs(t.elapsed_ms)}</span>
                            <span style={{ color: "#94a3b8" }}>
                              {tm.clock}
                            </span>
                          </div>
                        </div>
                        <div className="act-row-prompt">
                          {t.input_text || "—"}
                        </div>
                        <div
                          className={`act-row-reply${st === "failed" ? " err" : ""}`}
                        >
                          {t.speech || "No response text recorded"}
                        </div>
                      </button>
                    );
                  })}
                </div>
              ) : (
                <div className="act-table-wrap hud-scroll" data-testid="act-table-view">
                  <table className="act-table">
                    <colgroup>
                      <col style={{ width: "12%" }} />
                      <col style={{ width: "13%" }} />
                      <col style={{ width: "24%" }} />
                      <col style={{ width: "25%" }} />
                      <col style={{ width: "12%" }} />
                      <col style={{ width: "14%" }} />
                    </colgroup>
                    <thead>
                      <tr>
                        {(
                          [
                            ["ts", "Time", false],
                            ["status", "Status", false],
                            ["route", "Route", false],
                            ["model", "Model", false],
                            ["tools", "Tools", true],
                            ["elapsed_ms", "Latency", true],
                          ] as Array<[ActivitySortKey, string, boolean]>
                        ).map(([key, label, isNum]) => (
                          <th key={key} className={isNum ? "num" : undefined}>
                            <button
                              type="button"
                              data-testid={`act-sort-${key}`}
                              className={`act-sort-btn${sortKey === key ? " active" : ""}`}
                              onClick={() => toggleSort(key)}
                            >
                              <span>{label}</span>
                              {sortKey === key ? (
                                sortDir === "asc" ? (
                                  <ArrowUp size={11} />
                                ) : (
                                  <ArrowDown size={11} />
                                )
                              ) : null}
                            </button>
                          </th>
                        ))}
                      </tr>
                    </thead>
                    <tbody>
                      {visibleTurns.map((t) => {
                        const st = classifyTurnStatus(t);
                        const tm = formatClockAndAge(t.ts);
                        const failedTools = t.tool_calls.filter((c) => !c.ok).length;
                        const isSelected = t.turn_id === selectedId;
                        return (
                          <tr
                            key={t.turn_id}
                            data-testid={`act-table-row-${t.turn_id}`}
                            className={isSelected ? "selected" : undefined}
                            onClick={() => selectTurn(t)}
                          >
                            <td className="num" style={{ textAlign: "left" }}>
                              {tm.clock}
                            </td>
                            <td>
                              <span className={`act-badge ${st === "failed" ? "err" : "ok"}`}>
                                {st === "failed" ? "Failed" : "Succeeded"}
                              </span>
                            </td>
                            <td>{formatActivityLabel(t.route)}</td>
                            <td
                              style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}
                            >
                              {t.role_model || "—"}
                            </td>
                            <td className="num">
                              {t.tool_calls.length === 0
                                ? "0"
                                : failedTools > 0
                                  ? `${t.tool_calls.length} (${failedTools} err)`
                                  : `${t.tool_calls.length}`}
                            </td>
                            <td className="num">{formatDurationMs(t.elapsed_ms)}</td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}
            </div>

            {/* Turn Inspector Drawer */}
            {selectedTurn && latencyBreakdown && selectedTime ? (
              <aside className="act-inspector" data-testid="act-inspector">
                <div className="act-insp-header">
                  <div className="act-insp-title-block">
                    <div className="act-row-badges">
                      <span
                        className={`act-badge ${classifyTurnStatus(selectedTurn) === "failed" ? "err" : "ok"
                          }`}
                        data-testid="act-insp-status"
                      >
                        {classifyTurnStatus(selectedTurn) === "failed" ? "Failed" : "Succeeded"}
                      </span>
                      <span className="act-badge info">
                        {formatActivityLabel(selectedTurn.route)}
                      </span>
                      {selectedFailedModels > 0 ? (
                        <span className="act-badge warn">
                          {`${selectedFailedModels} failed primary`}
                        </span>
                      ) : null}
                    </div>
                    <div className="act-insp-id" data-testid="act-insp-id" title={selectedTurn.turn_id}>
                      {selectedTurn.turn_id}
                    </div>
                  </div>
                  <div style={{ display: "flex", gap: 4 }}>
                    <button
                      type="button"
                      data-testid="act-insp-refresh"
                      className="hud-icon-btn"
                      onClick={() => void refreshSelectedDetail(selectedTurn.turn_id)}
                      title="Refresh turn trace detail"
                      aria-label="Refresh turn detail"
                    >
                      <RefreshCw size={12} />
                    </button>
                    <button
                      type="button"
                      data-testid="act-insp-close"
                      className="hud-icon-btn close"
                      onClick={() => setSelectedId(null)}
                      title="Close inspector (Esc)"
                      aria-label="Close inspector"
                    >
                      <X size={13} />
                    </button>
                  </div>
                </div>

                <div className="act-insp-scroll-wrap">
                  <div className="act-insp-body hud-scroll">
                    {/* Metadata Grid */}
                    <div className="act-insp-section">
                      <div className="act-insp-sec-head">
                        <span className="act-insp-sec-title">Turn Metadata</span>
                        <span className="act-insp-sec-meta">{detailLoading ? "Syncing…" : selectedTime.age}</span>
                      </div>
                      <div className="act-insp-kv-grid">
                        <div className="act-insp-kv">
                          <span className="act-insp-k">Timestamp</span>
                          <span className="act-insp-v">
                            {selectedTime.full}
                          </span>
                        </div>
                        <div className="act-insp-kv">
                          <span className="act-insp-k">Verifier</span>
                          <span className="act-insp-v">
                            {formatActivityLabel(selectedTurn.verifier_type)}
                          </span>
                        </div>
                        <div className="act-insp-kv">
                          <span className="act-insp-k">Model</span>
                          <span className="act-insp-v">
                            {selectedTurn.role_model || "—"}
                          </span>
                        </div>
                        <div className="act-insp-kv">
                          <span className="act-insp-k">Source · Cost</span>
                          <span className="act-insp-v">
                            {`${formatActivityLabel(selectedTurn.source)} · $${selectedTurn.cost_usd.toFixed(4)}`}
                          </span>
                        </div>
                      </div>
                    </div>

                    {/* Prompt & Reply */}
                    <div className="act-insp-section">
                      <div className="act-insp-sec-head">
                        <span className="act-insp-sec-title">Prompt</span>
                        <span className="act-insp-sec-meta">{formatActivityLabel(selectedTurn.task_class)}</span>
                      </div>
                      <div className="act-insp-copy-box">{selectedTurn.input_text || "—"}</div>
                      <div className="act-insp-sec-head" style={{ marginTop: 4 }}>
                        <span className="act-insp-sec-title">
                          {classifyTurnStatus(selectedTurn) === "failed" ? "Error / Output" : "Response"}
                        </span>
                      </div>
                      <div
                        className="act-insp-copy-box"
                        style={
                          classifyTurnStatus(selectedTurn) === "failed"
                            ? { color: "#fecaca" }
                            : undefined
                        }
                      >
                        {selectedTurn.speech || "—"}
                      </div>
                    </div>

                    {/* Honest Latency Breakdown */}
                    <div className="act-insp-section" data-testid="act-latency-breakdown">
                      <div className="act-insp-sec-head">
                        <span className="act-insp-sec-title">Latency Breakdown</span>
                        <span className="act-insp-sec-meta">{`Wall ${formatDurationMs(latencyBreakdown.wallMs)}`}</span>
                      </div>
                      {latencyBreakdown.hasSubCalls ? (
                        <>
                          <div className="act-lat-bar" aria-label="Latency breakdown bar">
                            {latencyBreakdown.modelPct > 0 ? (
                              <div
                                className="act-lat-seg-model"
                                style={{ width: `${latencyBreakdown.modelPct}%` }}
                              />
                            ) : null}
                            {latencyBreakdown.toolPct > 0 ? (
                              <div
                                className="act-lat-seg-tool"
                                style={{ width: `${latencyBreakdown.toolPct}%` }}
                              />
                            ) : null}
                            {latencyBreakdown.overheadPct > 0 ? (
                              <div
                                className="act-lat-seg-overhead"
                                style={{ width: `${latencyBreakdown.overheadPct}%` }}
                              />
                            ) : null}
                          </div>
                          <div className="act-lat-legend">
                            <div className="act-lat-item">
                              <span className="act-lat-dot-label">
                                <span className="act-lat-dot" style={{ background: "#38bdf8" }} />
                                <span>Models</span>
                              </span>
                              <span>{formatDurationMs(latencyBreakdown.modelMs)}</span>
                            </div>
                            <div className="act-lat-item">
                              <span className="act-lat-dot-label">
                                <span className="act-lat-dot" style={{ background: "#10b981" }} />
                                <span>Tools</span>
                              </span>
                              <span>{formatDurationMs(latencyBreakdown.toolMs)}</span>
                            </div>
                            <div className="act-lat-item">
                              <span className="act-lat-dot-label">
                                <span className="act-lat-dot" style={{ background: "#f59e0b" }} />
                                <span>Overhead</span>
                              </span>
                              <span data-testid="act-overhead-ms">
                                {formatDurationMs(latencyBreakdown.overheadMs)}
                              </span>
                            </div>
                            <div className="act-lat-item">
                              <span className="act-lat-dot-label">
                                <span>Total Wall</span>
                              </span>
                              <span>{formatDurationMs(latencyBreakdown.wallMs)}</span>
                            </div>
                          </div>
                        </>
                      ) : (
                        <div className="act-kpi-sub">
                          No model or tool sub-call timings recorded for this turn.
                        </div>
                      )}
                    </div>

                    {/* Ordered Persisted Model Attempts */}
                    <div className="act-insp-section" data-testid="act-model-calls">
                      <div className="act-insp-sec-head">
                        <span className="act-insp-sec-title">Model Attempts</span>
                        <span className="act-insp-sec-meta">{`${selectedTurn.model_calls.length}`}</span>
                      </div>
                      {selectedTurn.model_calls.length === 0 ? (
                        <div className="act-kpi-sub">No persisted model attempts for this turn.</div>
                      ) : (
                        selectedTurn.model_calls.map((mc, idx) => (
                          <div
                            key={`${mc.ts}-${idx}`}
                            data-testid={`act-model-call-${idx}`}
                            className={`act-subcall-card${mc.ok ? "" : " failed"}`}
                          >
                            <div className="act-subcall-top">
                              <span className="act-subcall-name">
                                {`#${idx + 1} ${mc.model || mc.provider || "Model"}`}
                              </span>
                              <span className={`act-badge ${mc.ok ? "ok" : "err"}`}>
                                {mc.ok ? "OK" : "Failed"}
                              </span>
                            </div>
                            <div className="act-subcall-meta">
                              {[
                                mc.provider || "—",
                                formatActivityLabel(mc.purpose || mc.role),
                                formatDurationMs(mc.duration_ms),
                                mc.ttft_ms > 0 ? `TTFT ${mc.ttft_ms} ms` : null,
                                mc.prompt_tokens > 0 || mc.completion_tokens > 0
                                  ? `${mc.prompt_tokens}→${mc.completion_tokens} tok`
                                  : null,
                              ]
                                .filter((seg): seg is string => Boolean(seg))
                                .map((seg, segIdx) => (
                                  <span key={segIdx} className="act-meta-seg">
                                    {seg}
                                  </span>
                                ))}
                            </div>
                            {!mc.ok && mc.error ? (
                              <div className="act-subcall-err">{mc.error}</div>
                            ) : null}
                          </div>
                        ))
                      )}
                    </div>

                    {/* Ordered Persisted Tool Calls */}
                    <div className="act-insp-section" data-testid="act-tool-calls">
                      <div className="act-insp-sec-head">
                        <span className="act-insp-sec-title">Tool Calls</span>
                        <span className="act-insp-sec-meta">{`${selectedTurn.tool_calls.length}`}</span>
                      </div>
                      {selectedTurn.tool_calls.length === 0 ? (
                        <div className="act-kpi-sub">No tool calls executed during this turn.</div>
                      ) : (
                        selectedTurn.tool_calls.map((tc, idx) => (
                          <div
                            key={`${tc.step}-${tc.attempt}-${idx}`}
                            data-testid={`act-tool-call-${idx}`}
                            className={`act-subcall-card${tc.ok ? "" : " failed"}`}
                          >
                            <div className="act-subcall-top">
                              <span className="act-subcall-name">
                                {`Step ${tc.step} · ${formatToolDisplayName(tc.tool_name)}`}
                              </span>
                              <span className={`act-badge ${tc.ok ? "ok" : "err"}`}>
                                {tc.ok ? "OK" : "Failed"}
                              </span>
                            </div>
                            <div className="act-subcall-meta">
                              {[
                                `Attempt ${tc.attempt}`,
                                formatDurationMs(tc.duration_ms),
                                tc.args_hash ? `Hash ${tc.args_hash.slice(0, 8)}` : null,
                              ]
                                .filter(Boolean)
                                .join(" · ")}
                            </div>
                            {!tc.ok && tc.error ? (
                              <div className="act-subcall-err">{tc.error}</div>
                            ) : null}
                          </div>
                        ))
                      )}
                    </div>

                    {/* Collapsible Raw Payload Diagnostics */}
                    <details className="act-details" data-testid="act-raw-details">
                      <summary>Raw Turn Payload</summary>
                      <pre>{JSON.stringify(selectedTurn, null, 2)}</pre>
                    </details>
                  </div>
                </div>

                <div className="act-insp-footer">
                  <button
                    type="button"
                    data-testid="act-copy-id"
                    className={`act-btn compact ${copiedKey === "id" ? "ok" : ""}`}
                    onClick={() => void copyNative("id", selectedTurn.turn_id)}
                  >
                    {copiedKey === "id" ? <Check size={11} /> : <Copy size={11} />}
                    <span>{copiedKey === "id" ? "Copied ID" : "Copy ID"}</span>
                  </button>
                  <button
                    type="button"
                    data-testid="act-copy-json"
                    className={`act-btn compact ${copiedKey === "json" ? "ok" : ""}`}
                    onClick={() =>
                      void copyNative("json", JSON.stringify(selectedTurn, null, 2))
                    }
                  >
                    {copiedKey === "json" ? <Check size={11} /> : <Copy size={11} />}
                    <span>{copiedKey === "json" ? "Copied JSON" : "Copy Turn JSON"}</span>
                  </button>
                </div>
              </aside>
            ) : null}
          </div>
        )}
      </div>
    </PaneShell>
  );
}
