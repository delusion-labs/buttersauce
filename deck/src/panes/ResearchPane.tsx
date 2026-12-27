import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  BookmarkCheck,
  BookmarkPlus,
  BookOpen,
  Check,
  Copy,
  ExternalLink,
  FileText,
  RefreshCw,
  RotateCcw,
  Search,
  Send,
  ShieldAlert,
  Table2,
  WifiOff,
  X,
} from "lucide-react";
import { PaneShell } from "../components/PaneShell";
import {
  computeResearchKpis,
  filterAndSortSources,
  formatBriefMarkdown,
  formatCitationText,
  formatElapsedMs,
  formatResearchError,
  formatResearchProvider,
  formatResearchTimestamp,
  formatSessionOptionLabel,
  formatSourceStatusLabel,
  formatSourceStatusTone,
  formatSourcesBreakdown,
  parseLiveResearchResponse,
  parseMemoryResearchSessions,
  tokenizeBriefCitations,
  type ResearchPrivacyConfig,
  type ResearchSession,
  type ResearchSortCol,
  type ResearchSource,
  type ResearchStatusFilter,
  type SortDir,
} from "../research-helpers";

type ViewMode = "brief" | "table";

function clockLabel(d: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

export function ResearchPane() {
  const [privacy, setPrivacy] = useState<ResearchPrivacyConfig>({
    localOnly: true,
    mode: "local_only",
    configuredProviders: [],
  });
  const [sessions, setSessions] = useState<ResearchSession[]>([]);
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const [selectedSourceId, setSelectedSourceId] = useState<string | null>(null);

  const [viewMode, setViewMode] = useState<ViewMode>("brief");
  const [queryInput, setQueryInput] = useState("");
  const [queryValidationError, setQueryValidationError] = useState<string | null>(null);
  const [filterQuery, setFilterQuery] = useState("");
  const [statusFilter, setStatusFilter] = useState<ResearchStatusFilter>("all");
  const [domainFilter, setDomainFilter] = useState<string>("all");
  const [sortCol, setSortCol] = useState<ResearchSortCol>("index");
  const [sortDir, setSortDir] = useState<SortDir>("asc");

  const [loading, setLoading] = useState(true);
  const [querying, setQuerying] = useState(false);
  const [savingMemory, setSavingMemory] = useState(false);
  const [offline, setOffline] = useState(false);
  const [offlineDetail, setOfflineDetail] = useState<string | null>(null);
  const [partialError, setPartialError] = useState<{ summary: string; detail: string } | null>(
    null
  );
  const [lastQueryAttempt, setLastQueryAttempt] = useState<string | null>(null);
  const [lastSynced, setLastSynced] = useState<Date | null>(null);

  const [copiedTarget, setCopiedTarget] = useState<string | null>(null);
  const [actionFeedback, setActionFeedback] = useState<string | null>(null);
  const [listScrolled, setListScrolled] = useState(false);
  const [tableScrolled, setTableScrolled] = useState(false);
  const [winWidth, setWinWidth] = useState<number>(() =>
    typeof window !== "undefined" ? window.innerWidth : 1280
  );

  const filterInputRef = useRef<HTMLInputElement | null>(null);
  const queryInputRef = useRef<HTMLInputElement | null>(null);
  const copyTimerRef = useRef<number | null>(null);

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
          summary: "Clipboard copy failed",
          detail: formatResearchError(err),
        });
      }
    },
    [showCopied]
  );

  const loadSessions = useCallback(async () => {
    setLoading(true);
    try {
      const [privRes, memRes] = await Promise.allSettled([
        invoke<Record<string, unknown>>("research_privacy_config"),
        invoke<Record<string, unknown>>("memory_search", { query: "", limit: 150 }),
      ]);

      if (privRes.status === "fulfilled" && privRes.value) {
        const pv = privRes.value;
        const lo = pv.local_only === true || pv.mode === "local_only";
        const providers = Array.isArray(pv.configured_providers)
          ? pv.configured_providers.map(String)
          : [];
        setPrivacy({
          localOnly: lo,
          mode: lo ? "local_only" : "network_allowed",
          configuredProviders: providers,
        });
      }

      if (memRes.status === "rejected") {
        const msg = formatResearchError(memRes.reason);
        setOffline(true);
        setOfflineDetail(String(memRes.reason ?? msg));
        setPartialError(null);
        return;
      }

      const memPayload = memRes.value;
      if (memPayload && memPayload.ok === false) {
        const detail = String(
          memPayload.message ?? memPayload.detail ?? memPayload.error ?? "Research store offline"
        );
        setOffline(true);
        setOfflineDetail(detail);
        setPartialError(null);
        return;
      }

      // Allow proxy/backend to also declare local_only override dynamically on memory payload if present
      if (typeof memPayload?.local_only === "boolean") {
        setPrivacy((prev) => ({
          ...prev,
          localOnly: memPayload.local_only as boolean,
          mode: memPayload.local_only ? "local_only" : "network_allowed",
        }));
      }

      const parsed = parseMemoryResearchSessions(memPayload?.hits);
      setOffline(false);
      setOfflineDetail(null);
      setLastSynced(new Date());

      setSessions((prev) => {
        // Keep any unsaved live session from this window along with refreshed memory sessions
        const unsavedLive = prev.filter((s) => !s.savedToMemory);
        const merged = [...unsavedLive, ...parsed];
        return merged;
      });
      setActiveSessionId((prevId) => {
        if (prevId && parsed.some((s) => s.id === prevId)) return prevId;
        return parsed[0]?.id ?? prevId ?? null;
      });
    } catch (err) {
      setOffline(true);
      setOfflineDetail(String(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadSessions();
  }, [loadSessions]);

  // Keep activeSessionId pointing to a valid session when sessions list changes
  useEffect(() => {
    if (sessions.length === 0) {
      setActiveSessionId(null);
      setSelectedSourceId(null);
      return;
    }
    if (!activeSessionId || !sessions.some((s) => s.id === activeSessionId)) {
      setActiveSessionId(sessions[0].id);
      setSelectedSourceId(null);
    }
  }, [sessions, activeSessionId]);

  // Listen for live hud-update / research results pushed via Tauri events
  useEffect(() => {
    const unlisten = listen("hud-update", (ev) => {
      const raw = ev.payload as Record<string, unknown> | null;
      const p = ((raw?.payload as Record<string, unknown>) || raw || {}) as Record<string, unknown>;
      const hasContent =
        typeof p.text === "string" ||
        typeof p.answer === "string" ||
        typeof p.spoken === "string" ||
        Array.isArray(p.links) ||
        Array.isArray(p.sources);
      if (!hasContent) return;
      const qTitle = typeof p.title === "string" && p.title.trim() ? p.title.trim() : "Live Research";
      const session = parseLiveResearchResponse(qTitle, p);
      setSessions((prev) => [session, ...prev.filter((s) => s.id !== session.id)]);
      setActiveSessionId(session.id);
      setSelectedSourceId(null);
      setLastSynced(new Date());
    });
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, []);

  // Track viewport width so GTK <select> option strings fit cleanly without mid-word clipping
  useEffect(() => {
    const onResize = () => setWinWidth(window.innerWidth);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  // Global keyboard shortcuts: `/` focuses filter input, `Esc` closes Inspector in capture phase
  // so PaneShell does NOT hide the window when dismissing the Inspector.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (selectedSourceId) {
          e.preventDefault();
          e.stopPropagation();
          e.stopImmediatePropagation();
          setSelectedSourceId(null);
        }
        return;
      }
      if (e.key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey) {
        const tag = (e.target as HTMLElement | null)?.tagName?.toLowerCase();
        if (tag === "input" || tag === "textarea" || tag === "select") return;
        e.preventDefault();
        if (filterInputRef.current && !filterInputRef.current.disabled) {
          filterInputRef.current.focus();
        } else if (queryInputRef.current && !queryInputRef.current.disabled) {
          queryInputRef.current.focus();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [selectedSourceId]);

  const activeSession = useMemo(
    () => sessions.find((s) => s.id === activeSessionId) ?? null,
    [sessions, activeSessionId]
  );

  const domainOptions = useMemo(() => {
    if (!activeSession) return [];
    const set = new Set<string>();
    for (const s of activeSession.sources) {
      if (s.domain && s.domain !== "—") set.add(s.domain);
    }
    return Array.from(set).sort((a, b) => a.localeCompare(b));
  }, [activeSession]);

  // Brief view always preserves canonical [1]..[N] citation order; Table view applies column sort.
  const visibleBriefSources = useMemo(() => {
    if (!activeSession) return [];
    return filterAndSortSources(
      activeSession.sources,
      filterQuery,
      statusFilter,
      domainFilter,
      "index",
      "asc"
    );
  }, [activeSession, filterQuery, statusFilter, domainFilter]);

  const visibleTableSources = useMemo(() => {
    if (!activeSession) return [];
    return filterAndSortSources(
      activeSession.sources,
      filterQuery,
      statusFilter,
      domainFilter,
      sortCol,
      sortDir
    );
  }, [activeSession, filterQuery, statusFilter, domainFilter, sortCol, sortDir]);

  const visibleSources = viewMode === "table" ? visibleTableSources : visibleBriefSources;

  const sessionMaxChars = winWidth <= 1120 ? 15 : winWidth >= 1600 ? 40 : 25;

  const selectedSource: ResearchSource | null = useMemo(() => {
    if (!activeSession || !selectedSourceId) return null;
    return activeSession.sources.find((s) => s.id === selectedSourceId) ?? null;
  }, [activeSession, selectedSourceId]);

  const kpis = useMemo(
    () => computeResearchKpis(sessions, activeSession, visibleSources),
    [sessions, activeSession, visibleSources]
  );

  const hasActiveFilters =
    filterQuery.trim().length > 0 || statusFilter !== "all" || domainFilter !== "all";

  const resetFilters = useCallback(() => {
    setFilterQuery("");
    setStatusFilter("all");
    setDomainFilter("all");
  }, []);

  const toggleSort = useCallback(
    (col: ResearchSortCol) => {
      if (sortCol === col) {
        setSortDir((d) => (d === "asc" ? "desc" : "asc"));
      } else {
        setSortCol(col);
        setSortDir(col === "time" ? "desc" : "asc");
      }
    },
    [sortCol]
  );

  const runResearchQuery = useCallback(
    async (rawQuery: string) => {
      const clean = rawQuery.trim();
      if (!clean) {
        setQueryValidationError("Query is required.");
        return;
      }
      setQueryValidationError(null);
      if (privacy.localOnly) {
        setPartialError({
          summary: "Outbound web research is disabled in Local Only mode.",
          detail: "BUTTERSAUCE_LOCAL_ONLY=1 blocks external search requests. Saved sessions remain searchable.",
        });
        return;
      }

      setQuerying(true);
      setLastQueryAttempt(clean);
      setActionFeedback(null);
      const started = performance.now();
      try {
        const res = await invoke<Record<string, unknown>>("hive_pane_action", {
          action: "research",
          args: { query: clean },
        });
        const elapsed = Math.round(performance.now() - started);

        if (res?.local_only === true) {
          setPrivacy((prev) => ({ ...prev, localOnly: true, mode: "local_only" }));
          setPartialError({
            summary: "Outbound web research is disabled in Local Only mode.",
            detail: String(res.error ?? "BUTTERSAUCE_LOCAL_ONLY=1"),
          });
          return;
        }

        if (res && res.ok === false) {
          const msg = String(res.error ?? res.spoken ?? "Research query returned no results.");
          setPartialError({
            summary: `Research query failed: ${msg}`,
            detail: JSON.stringify(res, null, 2),
          });
          return;
        }

        const session = parseLiveResearchResponse(clean, res, elapsed);
        setPartialError(null);
        setSessions((prev) => [session, ...prev]);
        setActiveSessionId(session.id);
        setSelectedSourceId(null);
        setFilterQuery("");
        setStatusFilter("all");
        setDomainFilter("all");
        setLastSynced(new Date());
      } catch (err) {
        const msg = formatResearchError(err);
        if (sessions.length === 0 && /Cannot connect|refused/i.test(msg)) {
          setOffline(true);
          setOfflineDetail(String(err));
        } else {
          setPartialError({
            summary: `Live research failed (${msg}). Saved sessions remain available.`,
            detail: String(err),
          });
        }
      } finally {
        setQuerying(false);
      }
    },
    [privacy.localOnly, sessions.length]
  );

  const saveActiveToMemory = useCallback(async () => {
    if (!activeSession || savingMemory) return;
    setSavingMemory(true);
    setActionFeedback(null);
    try {
      const bodyText =
        activeSession.brief.trim() ||
        activeSession.sources.map((s) => `${s.title} (${s.url})`).join("\n") ||
        activeSession.query;
      const res = await invoke<Record<string, unknown>>("hive_pane_action", {
        action: "memory_store",
        args: {
          kind: "research",
          title: activeSession.query,
          body: bodyText,
          meta: {
            provider: activeSession.provider,
            retrieved_at: activeSession.retrievedAt,
            elapsed_ms: activeSession.elapsedMs,
            claim_verified: activeSession.claimVerified,
            sources: activeSession.sources.map((s) => ({
              title: s.title,
              url: s.url,
              snippet: s.snippet,
              provider: s.provider,
              http_status: s.httpStatus,
              status: s.status,
              claim_verified: s.claimVerified,
              score: s.score,
              retrieved_at: s.retrievedAt,
              error: s.error,
            })),
          },
        },
      });
      if (res && res.ok === false) {
        throw new Error(String(res.error ?? "Failed saving research session"));
      }
      const savedId = typeof res?.id === "number" ? res.id : null;
      setSessions((prev) =>
        prev.map((s) =>
          s.id === activeSession.id
            ? {
                ...s,
                id: savedId != null ? `mem-${savedId}` : s.id,
                memoryId: savedId ?? s.memoryId,
                savedToMemory: true,
              }
            : s
        )
      );
      if (savedId != null) {
        setActiveSessionId(`mem-${savedId}`);
      }
      setActionFeedback("Saved to Memory");
      window.setTimeout(() => setActionFeedback(null), 2200);
    } catch (err) {
      setPartialError({
        summary: "Could not save research session to memory.",
        detail: formatResearchError(err),
      });
    } finally {
      setSavingMemory(false);
    }
  }, [activeSession, savingMemory]);

  const openExternalSourceUrl = useCallback(async (src: ResearchSource) => {
    if (!src.safeUrl) return;
    try {
      await invoke("research_open_url", { url: src.safeUrl });
    } catch (err) {
      setPartialError({
        summary: "Could not launch external browser for URL.",
        detail: formatResearchError(err),
      });
    }
  }, []);

  // Honest semantic status pill
  const shellStatus: "live" | "warn" | "error" | "idle" = offline
    ? "error"
    : partialError
      ? "warn"
      : querying
        ? "warn"
        : privacy.localOnly
          ? "warn"
          : "live";

  const shellStatusLabel = offline
    ? "OFFLINE"
    : partialError
      ? "DEGRADED"
      : querying
        ? "QUERYING"
        : privacy.localOnly
          ? "LOCAL ONLY"
          : "READY";

  const shellSubtitle = offline
    ? "Research backend unreachable"
    : lastSynced
      ? `Research workbench · Synced ${clockLabel(lastSynced)}`
      : "Research workbench";

  const renderSortHead = (
    col: ResearchSortCol,
    label: string,
    rightAlign = false,
    extraClass = ""
  ) => {
    const active = sortCol === col;
    return (
      <th className={`${rightAlign ? "num" : ""} ${extraClass}`.trim()}>
        <button
          type="button"
          data-testid={`res-sort-${col}`}
          className={`res-sort-btn${rightAlign ? " num" : ""}${active ? " active" : ""}`}
          onClick={() => toggleSort(col)}
        >
          <span>{label}</span>
          {active ? (
            sortDir === "asc" ? (
              <ArrowUp size={11} />
            ) : (
              <ArrowDown size={11} />
            )
          ) : (
            <ArrowUpDown size={11} className="res-sort-idle" />
          )}
        </button>
      </th>
    );
  };

  const activeTime = activeSession ? formatResearchTimestamp(activeSession.retrievedAt) : null;
  const briefSegments = useMemo(
    () =>
      activeSession ? tokenizeBriefCitations(activeSession.brief, activeSession.sources.length) : [],
    [activeSession]
  );

  return (
    <PaneShell
      title="BUTTERSAUCE · RESEARCH"
      subtitle={shellSubtitle}
      status={shellStatus}
      statusLabel={shellStatusLabel}
      headerActions={
        !offline ? (
          <button
            type="button"
            data-testid="res-refresh-btn"
            className="act-btn"
            disabled={loading || querying}
            onClick={() => void loadSessions()}
          >
            <RefreshCw size={12} className={loading ? "spin" : ""} />
            <span>Refresh</span>
          </button>
        ) : undefined
      }
    >
      <div className="res-workbench" data-testid="res-workbench">
        {/* Top 5-Card Overview KPI Bar */}
        <section className="res-kpi-bar" data-testid="res-kpi-bar">
          <div className="res-kpi-card" data-testid="res-kpi-mode">
            <div className="res-kpi-top">
              <span className="res-kpi-label">Privacy Mode</span>
              <span
                className={`res-kpi-val ${
                  offline ? "muted" : privacy.localOnly ? "warn" : "ok"
                }`}
              >
                {offline ? "—" : privacy.localOnly ? "Local Only" : "Network"}
              </span>
            </div>
            <div className="res-kpi-sub">
              {offline
                ? "Unavailable"
                : privacy.localOnly
                  ? "Outbound search blocked"
                  : privacy.configuredProviders.length > 0
                    ? `${privacy.configuredProviders.length} providers ready`
                    : "Web search enabled"}
            </div>
          </div>

          <div className="res-kpi-card" data-testid="res-kpi-sessions">
            <div className="res-kpi-top">
              <span className="res-kpi-label">Sessions</span>
              <span className={`res-kpi-val ${offline ? "muted" : ""}`}>
                {offline ? "—" : `${kpis.sessionCount}`}
              </span>
            </div>
            <div className="res-kpi-sub">
              {offline
                ? "—"
                : kpis.sessionCount === 0
                  ? "No saved sessions"
                  : `${sessions.filter((s) => s.savedToMemory).length} saved in memory`}
            </div>
          </div>

          <div className="res-kpi-card" data-testid="res-kpi-sources">
            <div className="res-kpi-top">
              <span className="res-kpi-label">Sources</span>
              <span
                className={`res-kpi-val ${
                  offline
                    ? "muted"
                    : kpis.failedCount > 0
                      ? "warn"
                      : kpis.totalSources > 0
                        ? "info"
                        : ""
                }`}
              >
                {offline
                  ? "—"
                  : hasActiveFilters
                    ? `${kpis.visibleSources} / ${kpis.totalSources}`
                    : `${kpis.totalSources}`}
              </span>
            </div>
            <div className="res-kpi-sub">
              {offline ? "—" : formatSourcesBreakdown(kpis)}
            </div>
          </div>

          <div className="res-kpi-card" data-testid="res-kpi-latency">
            <div className="res-kpi-top">
              <span className="res-kpi-label">Elapsed</span>
              <span className={`res-kpi-val ${offline ? "muted" : ""}`}>
                {offline ? "—" : formatElapsedMs(kpis.elapsedMs)}
              </span>
            </div>
            <div className="res-kpi-sub">
              {offline
                ? "—"
                : activeSession
                  ? formatResearchProvider(activeSession.provider)
                  : "Awaiting query"}
            </div>
          </div>

          <div className="res-kpi-card" data-testid="res-kpi-freshness">
            <div className="res-kpi-top">
              <span className="res-kpi-label">Retrieved</span>
              <span
                className={`res-kpi-val ${
                  offline ? "muted" : kpis.stale ? "warn" : ""
                }`}
              >
                {offline ? "—" : kpis.latestAge}
              </span>
            </div>
            <div className="res-kpi-sub res-kpi-sub-row">
              {offline ? (
                <span>—</span>
              ) : !activeSession ? (
                <span>No active brief</span>
              ) : kpis.stale ? (
                <>
                  <span>Cached result</span>
                  <span className="act-badge warn res-mini-badge" data-testid="res-stale-tag">
                    STALE
                  </span>
                </>
              ) : (
                <span>{activeSession.claimVerified ? "Claims verified" : "Verification not run"}</span>
              )}
            </div>
          </div>
        </section>

        {/* Research Query Bar */}
        <form
          className="res-query-bar"
          data-testid="res-query-form"
          onSubmit={(e) => {
            e.preventDefault();
            void runResearchQuery(queryInput);
          }}
        >
          <div className="res-query-input-wrap">
            <Search size={13} className="res-input-icon" />
            <input
              ref={queryInputRef}
              type="text"
              data-testid="res-query-input"
              className="res-query-input"
              disabled={offline || querying}
              value={queryInput}
              onChange={(e) => {
                setQueryInput(e.target.value);
                if (queryValidationError) setQueryValidationError(null);
              }}
              placeholder={
                privacy.localOnly
                  ? "Outbound web research blocked in Local Only mode — filter saved sessions below"
                  : "Ask a factual or technical research question…"
              }
            />
            {queryInput.length > 0 && !offline ? (
              <button
                type="button"
                data-testid="res-query-clear"
                className="res-clear-btn"
                aria-label="Clear query"
                onClick={() => {
                  setQueryInput("");
                  setQueryValidationError(null);
                  queryInputRef.current?.focus();
                }}
              >
                <X size={12} />
              </button>
            ) : null}
          </div>
          <button
            type="submit"
            data-testid="res-query-submit"
            className="act-btn primary res-submit-btn"
            disabled={offline || querying || privacy.localOnly}
          >
            <Send size={12} />
            <span>{querying ? "Searching…" : "Run Research"}</span>
          </button>
        </form>

        {queryValidationError ? (
          <div className="res-inline-alert err" data-testid="res-validation-error" role="alert">
            <AlertTriangle size={13} />
            <span>{queryValidationError}</span>
          </div>
        ) : null}

        {!offline && privacy.localOnly ? (
          <div className="res-inline-alert warn" data-testid="res-local-only-banner">
            <ShieldAlert size={13} />
            <span>
              Local Only mode is active (outbound web search disabled). Cached and saved research
              sessions remain searchable below.
            </span>
          </div>
        ) : null}

        {!offline && partialError ? (
          <div className="res-partial-banner" data-testid="res-partial-error" role="alert">
            <div className="res-partial-left">
              <AlertTriangle size={14} />
              <span>{partialError.summary}</span>
            </div>
            <div className="res-partial-actions">
              <details className="act-details res-inline-details">
                <summary>Diagnostics</summary>
                <pre>{partialError.detail}</pre>
              </details>
              {lastQueryAttempt && !privacy.localOnly ? (
                <button
                  type="button"
                  data-testid="res-partial-retry"
                  className="act-btn primary"
                  disabled={querying}
                  onClick={() => void runResearchQuery(lastQueryAttempt)}
                >
                  Retry
                </button>
              ) : null}
              <button
                type="button"
                data-testid="res-partial-dismiss"
                className="act-btn"
                onClick={() => setPartialError(null)}
              >
                Dismiss
              </button>
            </div>
          </div>
        ) : null}

        {/* Toolbar: View Switch, Source Filter, Status Chips, Session/Domain Selects */}
        <section className="res-toolbar" data-testid="res-toolbar">
          <div className="res-toolbar-left">
            <div className="res-seg-group" data-testid="res-view-toggle">
              <button
                type="button"
                data-testid="res-view-brief"
                className={`res-seg-btn${!offline && viewMode === "brief" ? " active" : ""}`}
                disabled={offline}
                onClick={() => setViewMode("brief")}
              >
                <FileText size={12} />
                <span>Brief</span>
              </button>
              <button
                type="button"
                data-testid="res-view-table"
                className={`res-seg-btn${!offline && viewMode === "table" ? " active" : ""}`}
                disabled={offline}
                onClick={() => setViewMode("table")}
              >
                <Table2 size={12} />
                <span>Table</span>
              </button>
            </div>

            <div className="act-search-wrap res-filter-wrap">
              <Search size={12} className="act-search-icon" />
              <input
                ref={filterInputRef}
                type="text"
                data-testid="res-filter-input"
                className="act-search-input"
                disabled={offline}
                value={filterQuery}
                onChange={(e) => setFilterQuery(e.target.value)}
                placeholder="Filter sources… (/)"
              />
              {filterQuery.length > 0 && !offline ? (
                <button
                  type="button"
                  data-testid="res-filter-clear"
                  className="act-search-clear"
                  aria-label="Clear source filter"
                  onClick={() => {
                    setFilterQuery("");
                    filterInputRef.current?.focus();
                  }}
                >
                  <X size={11} />
                </button>
              ) : null}
            </div>

            <div className="act-chip-group" data-testid="res-status-chips">
              <button
                type="button"
                data-testid="res-chip-all"
                className={`act-chip${!offline && statusFilter === "all" ? " active" : ""}`}
                disabled={offline}
                onClick={() => setStatusFilter("all")}
              >
                <span>All</span>
                <span className="act-chip-count">{offline ? "—" : kpis.totalSources}</span>
              </button>
              <button
                type="button"
                data-testid="res-chip-fetched"
                className={`act-chip ok${!offline && statusFilter === "fetched" ? " active" : ""}`}
                disabled={offline}
                onClick={() => setStatusFilter("fetched")}
              >
                <span>Fetched</span>
                <span className="act-chip-count">{offline ? "—" : kpis.fetchedCount}</span>
              </button>
              <button
                type="button"
                data-testid="res-chip-unverified"
                className={`act-chip warn${!offline && statusFilter === "unverified" ? " active" : ""}`}
                disabled={offline}
                onClick={() => setStatusFilter("unverified")}
              >
                <span>Unverified</span>
                <span className="act-chip-count">{offline ? "—" : kpis.unverifiedCount}</span>
              </button>
              <button
                type="button"
                data-testid="res-chip-failed"
                className={`act-chip err${!offline && statusFilter === "failed" ? " active" : ""}`}
                disabled={offline}
                onClick={() => setStatusFilter("failed")}
              >
                <span>Failed</span>
                <span className="act-chip-count">{offline ? "—" : kpis.failedCount}</span>
              </button>
            </div>
          </div>

          <div className="res-toolbar-right">
            {hasActiveFilters && !offline ? (
              <span className="res-visible-pill" data-testid="res-visible-count">
                {`Showing ${kpis.visibleSources} / ${kpis.totalSources}`}
              </span>
            ) : null}
            {hasActiveFilters && !offline && visibleSources.length > 0 ? (
              <button
                type="button"
                data-testid="res-reset-filters"
                className="act-btn"
                onClick={resetFilters}
              >
                <RotateCcw size={11} />
                <span>Reset</span>
              </button>
            ) : null}
            <select
              data-testid="res-session-select"
              className="act-select res-session-select"
              aria-label="Select research session"
              disabled={offline || sessions.length === 0}
              value={activeSessionId ?? ""}
              onChange={(e) => {
                setActiveSessionId(e.target.value);
                setSelectedSourceId(null);
                setDomainFilter("all");
              }}
            >
              {offline || sessions.length === 0 ? (
                <option value="">No Sessions</option>
              ) : (
                sessions.map((s) => (
                  <option key={s.id} value={s.id}>
                    {formatSessionOptionLabel(s.query, s.sources.length, sessionMaxChars)}
                  </option>
                ))
              )}
            </select>
            <select
              data-testid="res-domain-select"
              className="act-select"
              aria-label="Filter by domain"
              disabled={offline || domainOptions.length === 0}
              value={domainFilter}
              onChange={(e) => setDomainFilter(e.target.value)}
            >
              <option value="all">
                {!offline && domainOptions.length > 0
                  ? `All Domains (${domainOptions.length})`
                  : "All Domains"}
              </option>
              {domainOptions.map((dom) => (
                <option key={dom} value={dom}>
                  {dom}
                </option>
              ))}
            </select>
          </div>
        </section>

        {/* Main Workspace: Offline | Empty | Content + Optional Inspector */}
        {offline ? (
          <div className="res-center-stage" data-testid="res-offline-panel">
            <div className="res-empty-card">
              <WifiOff size={26} className="res-empty-icon err" />
              <div className="res-empty-title">Research Offline</div>
              <div className="res-empty-body">
                Could not reach the local Hive research or memory service. Verify that buttersauce-hive is
                running and retry.
              </div>
              <button
                type="button"
                data-testid="res-retry-connection"
                className="act-btn primary"
                onClick={() => void loadSessions()}
              >
                <RefreshCw size={12} />
                <span>Retry Connection</span>
              </button>
              <details className="act-details res-offline-details" data-testid="res-offline-details">
                <summary>Technical Diagnostics</summary>
                <pre>{offlineDetail || "Connection refused on local Hive endpoint."}</pre>
              </details>
            </div>
          </div>
        ) : !activeSession ? (
          <div className="res-center-stage" data-testid="res-empty-panel">
            <div className="res-empty-card">
              <BookOpen size={26} className="res-empty-icon" />
              <div className="res-empty-title">No Research Sessions</div>
              <div className="res-empty-body">
                {privacy.localOnly
                  ? "Local Only mode is active and no saved research sessions were found in memory. Switch off BUTTERSAUCE_LOCAL_ONLY to run live web queries."
                  : "Enter a topic or question above to retrieve grounded findings, numbered citations, and inspectable source records."}
              </div>
              {!privacy.localOnly ? (
                <button
                  type="button"
                  className="act-btn primary"
                  onClick={() => queryInputRef.current?.focus()}
                >
                  <Search size={12} />
                  <span>Focus Query Input</span>
                </button>
              ) : null}
            </div>
          </div>
        ) : (
          <div
            className={`act-workspace res-workspace${selectedSource ? " with-inspector" : ""}`}
            data-testid="res-workspace"
          >
            {/* Primary Left Pane */}
            <div className="res-main-col">
              {viewMode === "brief" ? (
                <>
                  {/* Synthesis Brief Card */}
                  <section className="res-brief-card" data-testid="res-brief-card">
                    <div className="res-brief-head">
                      <div className="res-brief-title-col">
                        <div className="res-brief-title">{activeSession.query}</div>
                        <div className="res-brief-meta">
                          <span className="res-meta-chip">
                            {formatResearchProvider(activeSession.provider)}
                          </span>
                          <span className="res-meta-chip">
                            {activeTime ? `${activeTime.short} (${activeTime.age})` : "—"}
                          </span>
                          {activeSession.elapsedMs != null ? (
                            <span className="res-meta-chip">
                              {formatElapsedMs(activeSession.elapsedMs)}
                            </span>
                          ) : null}
                          <span
                            className={`act-badge ${activeSession.claimVerified ? "ok" : "warn"}`}
                            data-testid="res-brief-verify-badge"
                          >
                            {activeSession.claimVerified ? "Claims Verified" : "Unverified Summary"}
                          </span>
                        </div>
                      </div>

                      <div className="res-brief-actions">
                        <button
                          type="button"
                          data-testid="res-copy-brief"
                          className="act-btn"
                          onClick={() =>
                            void copyNative("brief", formatBriefMarkdown(activeSession))
                          }
                        >
                          {copiedTarget === "brief" ? <Check size={12} /> : <Copy size={12} />}
                          <span>{copiedTarget === "brief" ? "Copied Brief" : "Copy Brief"}</span>
                        </button>
                        <button
                          type="button"
                          data-testid="res-save-memory"
                          className={`act-btn${activeSession.savedToMemory ? "" : " primary"}`}
                          disabled={savingMemory || activeSession.savedToMemory}
                          onClick={() => void saveActiveToMemory()}
                        >
                          {activeSession.savedToMemory ? (
                            <BookmarkCheck size={12} />
                          ) : (
                            <BookmarkPlus size={12} />
                          )}
                          <span>
                            {savingMemory
                              ? "Saving…"
                              : actionFeedback ||
                                (activeSession.savedToMemory ? "Saved in Memory" : "Save to Memory")}
                          </span>
                        </button>
                      </div>
                    </div>

                    <div className="res-brief-body" data-testid="res-brief-body">
                      {briefSegments.length === 0 ? (
                        <span className="res-muted-text">
                          No synthesis text returned for this session.
                        </span>
                      ) : (
                        briefSegments.map((seg, i) =>
                          seg.kind === "text" ? (
                            <span key={i}>{seg.value}</span>
                          ) : (
                            <button
                              key={i}
                              type="button"
                              data-testid={`res-cite-${seg.index}`}
                              className={`res-cite-pill${
                                selectedSource?.index === seg.index ? " active" : ""
                              }`}
                              onClick={() => {
                                const target = activeSession.sources.find(
                                  (s) => s.index === seg.index
                                );
                                if (target) setSelectedSourceId(target.id);
                              }}
                            >
                              {`[${seg.index}]`}
                            </button>
                          )
                        )
                      )}
                    </div>
                  </section>

                  {/* Sources List */}
                  {visibleSources.length === 0 ? (
                    <div className="res-center-stage" data-testid="res-nomatch-panel">
                      <div className="res-empty-card">
                        <Search size={22} className="res-empty-icon" />
                        <div className="res-empty-title">
                          {hasActiveFilters ? "No Matching Sources" : "No Cited Sources"}
                        </div>
                        <div className="res-empty-body">
                          {hasActiveFilters
                            ? "Adjust or reset your search filter, status chip, or domain filter to view session sources."
                            : "This research record contains synthesis notes without structured source URLs."}
                        </div>
                        {hasActiveFilters ? (
                          <button
                            type="button"
                            data-testid="res-empty-reset"
                            className="act-btn primary"
                            onClick={resetFilters}
                          >
                            <RotateCcw size={12} />
                            <span>Reset Filters</span>
                          </button>
                        ) : null}
                      </div>
                    </div>
                  ) : (
                    <div className={`res-scroll-wrap${listScrolled ? " scrolled" : ""}`}>
                      <div
                        className="res-sources-list hud-scroll"
                        data-testid="res-sources-list"
                        onScroll={(e) => setListScrolled(e.currentTarget.scrollTop > 4)}
                      >
                        {visibleBriefSources.map((src) => {
                          const isSel = selectedSourceId === src.id;
                          const tm = formatResearchTimestamp(src.retrievedAt);
                          return (
                            <button
                              key={src.id}
                              type="button"
                              data-testid={`res-source-card-${src.index}`}
                              className={`res-source-card${isSel ? " selected" : ""}${
                                src.status === "failed" ? " failed" : ""
                              }`}
                              onClick={() => setSelectedSourceId(src.id)}
                            >
                              <div className="res-source-top">
                                <div className="res-source-head-left">
                                  <span className="res-index-pill">{`[${src.index}]`}</span>
                                  <span className="res-source-title">{src.title}</span>
                                </div>
                                <div className="res-source-head-right">
                                  <span className={`act-badge ${formatSourceStatusTone(src)}`}>
                                    {formatSourceStatusLabel(src)}
                                  </span>
                                </div>
                              </div>
                              <div className="res-source-meta">
                                <span
                                  className={`res-domain-text${src.domain === "—" ? " muted" : ""}`}
                                >
                                  {src.domain === "—" ? "No domain" : src.domain}
                                </span>
                                <span className="res-meta-chip">
                                  {formatResearchProvider(src.provider)}
                                </span>
                                {src.score != null ? (
                                  <span className="res-meta-chip">{`${Math.round(
                                    src.score * 100
                                  )}% match`}</span>
                                ) : null}
                                <span className="res-age-text">{tm.age}</span>
                              </div>
                              {src.error ? (
                                <div className="res-source-err">{src.error}</div>
                              ) : src.snippet ? (
                                <div className="res-source-snippet">{src.snippet}</div>
                              ) : null}
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}
                </>
              ) : visibleSources.length === 0 ? (
                <div className="res-center-stage" data-testid="res-nomatch-panel">
                  <div className="res-empty-card">
                    <Search size={22} className="res-empty-icon" />
                    <div className="res-empty-title">
                      {hasActiveFilters ? "No Matching Sources" : "No Cited Sources"}
                    </div>
                    <div className="res-empty-body">
                      {hasActiveFilters
                        ? "Adjust or reset your search filter, status chip, or domain filter to view session sources."
                        : "This research record contains synthesis notes without structured source URLs."}
                    </div>
                    {hasActiveFilters ? (
                      <button
                        type="button"
                        data-testid="res-empty-reset"
                        className="act-btn primary"
                        onClick={resetFilters}
                      >
                        <RotateCcw size={12} />
                        <span>Reset Filters</span>
                      </button>
                    ) : null}
                  </div>
                </div>
              ) : (
                <div className={`res-table-scroll-wrap${tableScrolled ? " scrolled" : ""}`}>
                  <div
                    className="act-table-wrap hud-scroll"
                    data-testid="res-sources-table-wrap"
                    onScroll={(e) => setTableScrolled(e.currentTarget.scrollTop > 4)}
                  >
                    <table className="act-table res-table" data-testid="res-sources-table">
                      <colgroup>
                        <col style={{ width: 52 }} />
                        <col />
                        <col className="res-col-secondary" style={{ width: 170 }} />
                        <col style={{ width: 118 }} />
                        <col className="res-col-secondary" style={{ width: 110 }} />
                      </colgroup>
                      <thead>
                        <tr>
                          {renderSortHead("index", "#")}
                          {renderSortHead("title", "Source")}
                          {renderSortHead("domain", "Domain", false, "res-col-secondary")}
                          {renderSortHead("status", "Status", false, "res-badge-cell")}
                          {renderSortHead("time", "Retrieved", true, "res-col-secondary")}
                        </tr>
                      </thead>
                      <tbody>
                        {visibleTableSources.map((src) => {
                          const isSel = selectedSourceId === src.id;
                          const tm = formatResearchTimestamp(src.retrievedAt);
                          return (
                            <tr
                              key={src.id}
                              data-testid={`res-table-row-${src.index}`}
                              className={isSel ? "selected" : undefined}
                              onClick={() => setSelectedSourceId(src.id)}
                            >
                              <td className="res-num-cell">{`#${src.index}`}</td>
                              <td className="res-title-cell">{src.title}</td>
                              <td className="res-col-secondary res-mono-cell">
                                {src.domain === "—" ? "No domain" : src.domain}
                              </td>
                              <td className="res-badge-cell">
                                <span className={`act-badge ${formatSourceStatusTone(src)}`}>
                                  {formatSourceStatusLabel(src)}
                                </span>
                              </td>
                              <td className="num res-col-secondary">{tm.age}</td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}
            </div>

            {/* Right-Side Framed Source Inspector Drawer */}
            {selectedSource ? (
              <aside className="act-inspector res-inspector" data-testid="res-inspector">
                <div className="act-insp-header">
                  <div className="act-insp-title-block">
                    <div className="act-row-badges">
                      <span className="res-index-pill">{`[${selectedSource.index}]`}</span>
                      <span className={`act-badge ${formatSourceStatusTone(selectedSource)}`}>
                        {formatSourceStatusLabel(selectedSource)}
                      </span>
                    </div>
                    <div className="res-insp-title" data-testid="res-insp-title">
                      {selectedSource.title}
                    </div>
                    <div className="res-insp-url" data-testid="res-insp-url">
                      {selectedSource.url || "—"}
                    </div>
                  </div>
                  <button
                    type="button"
                    data-testid="res-insp-close"
                    className="hud-icon-btn"
                    aria-label="Close source inspector"
                    onClick={() => setSelectedSourceId(null)}
                  >
                    <X size={13} />
                  </button>
                </div>

                <div className="act-insp-scroll-wrap">
                  <div className="act-insp-body hud-scroll">
                    {!selectedSource.claimVerified ? (
                      <div className="res-verify-notice" data-testid="res-verify-notice">
                        <ShieldAlert size={13} />
                        <span>
                          Claim-support verification was not run on this source. Confirm primary
                          text before relying on excerpts.
                        </span>
                      </div>
                    ) : null}

                    {selectedSource.error ? (
                      <div className="res-insp-err-box">
                        <div className="act-insp-sec-title">Fetch Error</div>
                        <div>{selectedSource.error}</div>
                      </div>
                    ) : null}

                    <div className="act-insp-section">
                      <div className="act-insp-sec-head">
                        <span className="act-insp-sec-title">Excerpt</span>
                        <span className="act-insp-sec-meta">
                          {formatResearchTimestamp(selectedSource.retrievedAt).age}
                        </span>
                      </div>
                      <div className="res-insp-excerpt">
                        {selectedSource.snippet || "No excerpt returned by provider."}
                      </div>
                    </div>

                    <div className="act-insp-section">
                      <div className="act-insp-sec-head">
                        <span className="act-insp-sec-title">Source Metadata</span>
                      </div>
                      <div className="act-insp-kv-grid">
                        <div className="act-insp-kv">
                          <span className="act-insp-k">Domain</span>
                          <span className="act-insp-v">{selectedSource.domain}</span>
                        </div>
                        <div className="act-insp-kv">
                          <span className="act-insp-k">Provider</span>
                          <span className="act-insp-v">
                            {formatResearchProvider(selectedSource.provider)}
                          </span>
                        </div>
                        <div className="act-insp-kv">
                          <span className="act-insp-k">HTTP Status</span>
                          <span className="act-insp-v">
                            {selectedSource.httpStatus != null
                              ? `${selectedSource.httpStatus}`
                              : "—"}
                          </span>
                        </div>
                        <div className="act-insp-kv">
                          <span className="act-insp-k">Retrieved</span>
                          <span className="act-insp-v">
                            {formatResearchTimestamp(selectedSource.retrievedAt).short}
                          </span>
                        </div>
                        <div className="act-insp-kv">
                          <span className="act-insp-k">Relevance</span>
                          <span className="act-insp-v">
                            {selectedSource.score != null
                              ? `${Math.round(selectedSource.score * 100)}%`
                              : "—"}
                          </span>
                        </div>
                        <div className="act-insp-kv">
                          <span className="act-insp-k">Verification</span>
                          <span className="act-insp-v">
                            {selectedSource.claimVerified ? "Verified" : "Not Run"}
                          </span>
                        </div>
                      </div>
                    </div>

                    <details className="act-details" data-testid="res-raw-details">
                      <summary>Raw Source Payload</summary>
                      <pre>{JSON.stringify(selectedSource.raw, null, 2)}</pre>
                    </details>
                  </div>
                </div>

                <div className="act-insp-footer res-insp-footer">
                  <button
                    type="button"
                    data-testid="res-copy-url"
                    className="act-btn"
                    disabled={!selectedSource.url}
                    onClick={() => void copyNative("url", selectedSource.url)}
                  >
                    {copiedTarget === "url" ? <Check size={12} /> : <Copy size={12} />}
                    <span>{copiedTarget === "url" ? "Copied URL" : "Copy URL"}</span>
                  </button>
                  <button
                    type="button"
                    data-testid="res-copy-citation"
                    className="act-btn"
                    onClick={() =>
                      void copyNative("citation", formatCitationText(selectedSource))
                    }
                  >
                    {copiedTarget === "citation" ? <Check size={12} /> : <Copy size={12} />}
                    <span>
                      {copiedTarget === "citation"
                        ? "Copied Citation"
                        : winWidth <= 1120
                          ? "Citation"
                          : "Copy Citation"}
                    </span>
                  </button>
                  <button
                    type="button"
                    data-testid="res-open-url"
                    className="act-btn"
                    disabled={!selectedSource.safeUrl}
                    onClick={() => void openExternalSourceUrl(selectedSource)}
                  >
                    <ExternalLink size={12} />
                    <span>
                      {selectedSource.safeUrl
                        ? winWidth <= 1120
                          ? "Open"
                          : "Open URL"
                        : "Unsafe URL"}
                    </span>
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
