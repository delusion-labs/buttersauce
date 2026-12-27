import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertTriangle,
  ArrowDown,
  ArrowRight,
  ArrowUp,
  ArrowUpDown,
  Brain,
  Check,
  ChevronRight,
  Copy,
  List,
  Maximize2,
  Minus,
  Network,
  Pin,
  PinOff,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  Trash2,
  X,
} from "lucide-react";
import { PaneShell } from "../components/PaneShell";
import {
  KIND_COLOR,
  STANDARD_KINDS,
  buildFullMemoryGraph,
  computePillSize,
  filterMemoryGraph,
  formatBackendError,
  formatTimestamp,
  intersectRectBoundary,
  layoutMemoryGraphScaled,
  placeDenseHubLabels,
  sortMemoryNodes,
  type GraphEdge,
  type GraphNode,
  type MemoryStats,
  type RawGraphTriple,
  type RawMemoryHit,
  type SortColumn,
  type SortDir,
} from "../memory-graph-layout";

function truncatePredicate(text: string, maxChars = 18): string {
  const t = text.trim();
  if (t.length <= maxChars) return t;
  return `${t.slice(0, maxChars - 1)}…`;
}

async function copyToClipboard(text: string): Promise<boolean> {
  try {
    await invoke("hud_clipboard_text", { text });
    return true;
  } catch {
    // Fall through to browser Clipboard API when running outside Tauri.
  }
  try {
    if (navigator?.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall through to execCommand fallback for headless/unfocused webviews.
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand("copy");
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}

export function MemoryGraphPane() {
  const stageRef = useRef<HTMLDivElement | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const dragMovedRef = useRef(false);

  const [stageSize, setStageSize] = useState({ w: 760, h: 500 });
  const [viewMode, setViewMode] = useState<"graph" | "table">("graph");

  const [queryInput, setQueryInput] = useState("");
  const [activeQuery, setActiveQuery] = useState("");
  const [filterKind, setFilterKind] = useState<string>("all");
  const [filterDomain, setFilterDomain] = useState<string>("all");
  const [pinnedOnly, setPinnedOnly] = useState(false);

  const [sortCol, setSortCol] = useState<SortColumn>("createdAt");
  const [sortDir, setSortDir] = useState<SortDir>("desc");

  const [rawHits, setRawHits] = useState<RawMemoryHit[]>([]);
  const [rawTriples, setRawTriples] = useState<RawGraphTriple[]>([]);
  const [stats, setStats] = useState<MemoryStats | null>(null);
  const [searchEngine, setSearchEngine] = useState<string | null>(null);

  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [hoveredNodeId, setHoveredNodeId] = useState<string | null>(null);
  const [hoveredEdgeId, setHoveredEdgeId] = useState<string | null>(null);

  const [zoom, setZoom] = useState(1.0);
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [drag, setDrag] = useState<{ sx: number; sy: number; px: number; py: number } | null>(null);

  const [loading, setLoading] = useState(true);
  const [hasLoadedOnce, setHasLoadedOnce] = useState(false);
  const [loadErr, setLoadErr] = useState<string | null>(null);
  const [actionErr, setActionErr] = useState<string | null>(null);
  const [actionBusy, setActionBusy] = useState<"pin" | "delete" | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<"id" | "content" | null>(null);

  const loadMemory = useCallback(async (q: string) => {
    const trimmed = q.trim();
    setLoading(true);
    setLoadErr(null);
    setActiveQuery(trimmed);

    try {
      const errs: string[] = [];
      const [searchRes, graphRes, statsRes] = await Promise.all([
        invoke<Record<string, unknown>>("memory_search", { query: trimmed, limit: 180 }).catch((e) => {
          errs.push(`memory_search: ${formatBackendError(e)}`);
          return null;
        }),
        invoke<Record<string, unknown>>("graph_recent", { limit: 220 }).catch((e) => {
          errs.push(`graph_recent: ${formatBackendError(e)}`);
          return null;
        }),
        invoke<Record<string, unknown>>("memory_stats").catch((e) => {
          errs.push(`memory_stats: ${formatBackendError(e)}`);
          return null;
        }),
      ]);

      if (searchRes && searchRes.ok === false) {
        errs.push(`memory_search: ${formatBackendError(searchRes)}`);
      }
      if (graphRes && graphRes.ok === false) {
        errs.push(`graph_recent: ${formatBackendError(graphRes)}`);
      }
      if (statsRes && statsRes.ok === false) {
        errs.push(`memory_stats: ${formatBackendError(statsRes)}`);
      }

      const hitsArr: RawMemoryHit[] = Array.isArray(searchRes?.hits)
        ? (searchRes.hits as RawMemoryHit[])
        : [];
      const triplesArr: RawGraphTriple[] = Array.isArray(graphRes?.triples)
        ? (graphRes.triples as RawGraphTriple[])
        : [];

      if (searchRes && searchRes.ok !== false) {
        setRawHits(hitsArr);
        setSearchEngine(typeof searchRes.engine === "string" ? searchRes.engine : null);
      } else if (errs.length >= 2) {
        setRawHits([]);
      }

      if (graphRes && graphRes.ok !== false) {
        setRawTriples(triplesArr);
      } else if (errs.length >= 2) {
        setRawTriples([]);
      }

      if (statsRes && statsRes.ok !== false && statsRes.stats && typeof statsRes.stats === "object") {
        setStats(statsRes.stats as MemoryStats);
      } else if (!statsRes || statsRes.ok === false) {
        setStats(null);
      }

      if (errs.length > 0) {
        setLoadErr(errs.join(" · "));
      }
    } finally {
      setLoading(false);
      setHasLoadedOnce(true);
    }
  }, []);

  useEffect(() => {
    void loadMemory("");
  }, [loadMemory]);

  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const update = () => {
      const r = el.getBoundingClientRect();
      if (r.width > 80 && r.height > 80) {
        setStageSize({ w: Math.round(r.width), h: Math.round(r.height) });
      }
    };
    update();
    if (typeof ResizeObserver !== "undefined") {
      const ro = new ResizeObserver(update);
      ro.observe(el);
      return () => ro.disconnect();
    }
    return undefined;
  }, [viewMode, selectedId]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const inField =
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable);

      if (e.key === "/" && !inField && !e.ctrlKey && !e.metaKey && !e.altKey) {
        e.preventDefault();
        searchInputRef.current?.focus();
        searchInputRef.current?.select();
        return;
      }
      if (e.key === "Escape") {
        if (confirmDeleteId !== null) {
          setConfirmDeleteId(null);
        } else if (selectedId !== null) {
          setSelectedId(null);
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [confirmDeleteId, selectedId]);

  useEffect(() => {
    setConfirmDeleteId(null);
    setCopiedKey(null);
  }, [selectedId]);

  const fullGraph = useMemo(() => {
    if (!activeQuery) {
      return buildFullMemoryGraph(rawHits, rawTriples, 220);
    }
    const qLower = activeQuery.toLowerCase();
    const hitTitles = new Set(
      rawHits
        .map((h) => String(h?.title || h?.label || "").trim().toLowerCase())
        .filter(Boolean)
    );
    const matchingTriples = rawTriples.filter((t) => {
      const s = String(t?.subject || "").trim().toLowerCase();
      const o = String(t?.object || "").trim().toLowerCase();
      const p = String(t?.predicate || "").trim().toLowerCase();
      if (hitTitles.size > 0 && (hitTitles.has(s) || hitTitles.has(o))) return true;
      return s.includes(qLower) || o.includes(qLower) || p.includes(qLower);
    });
    return buildFullMemoryGraph(rawHits, matchingTriples, 220);
  }, [rawHits, rawTriples, activeQuery]);

  const availableDomains = useMemo(() => {
    const set = new Set<string>();
    for (const n of fullGraph.nodes) {
      if (n.domain) set.add(n.domain);
    }
    return Array.from(set).sort();
  }, [fullGraph.nodes]);

  const kindCounts = useMemo(() => {
    const base = filterMemoryGraph(fullGraph, {
      kind: "all",
      domain: filterDomain,
      pinnedOnly,
    });
    const counts: Record<string, number> = { all: base.nodes.length };
    for (const n of base.nodes) {
      counts[n.kind] = (counts[n.kind] || 0) + 1;
    }
    return counts;
  }, [fullGraph, filterDomain, pinnedOnly]);

  const kindChipList = useMemo(() => {
    const list: string[] = [...STANDARD_KINDS];
    for (const k of Object.keys(kindCounts)) {
      if (k !== "all" && !list.includes(k)) list.push(k);
    }
    return list;
  }, [kindCounts]);

  const loadedPinnedCount = useMemo(
    () => fullGraph.nodes.filter((n) => n.pinned).length,
    [fullGraph.nodes]
  );

  const filteredGraph = useMemo(
    () =>
      filterMemoryGraph(fullGraph, {
        kind: filterKind,
        domain: filterDomain,
        pinnedOnly,
      }),
    [fullGraph, filterKind, filterDomain, pinnedOnly]
  );

  // Strict post-filter counts (never report shown > total or stale pinned counts)
  const visibleRecordCount = useMemo(
    () => filteredGraph.nodes.filter((n) => n.recordId !== null).length,
    [filteredGraph.nodes]
  );
  const visibleGraphOnlyCount = filteredGraph.nodes.length - visibleRecordCount;
  const visiblePinnedCount = useMemo(
    () => filteredGraph.nodes.filter((n) => n.pinned).length,
    [filteredGraph.nodes]
  );

  const layout = useMemo(
    () => layoutMemoryGraphScaled(filteredGraph.nodes, filteredGraph.edges, stageSize.w, stageSize.h),
    [filteredGraph.nodes, filteredGraph.edges, stageSize.w, stageSize.h]
  );

  const sortedNodes = useMemo(
    () => sortMemoryNodes(layout.nodes, sortCol, sortDir),
    [layout.nodes, sortCol, sortDir]
  );

  useEffect(() => {
    if (selectedId && !layout.nodes.some((n) => n.id === selectedId)) {
      setSelectedId(null);
    }
  }, [layout.nodes, selectedId]);

  const selected: GraphNode | null = useMemo(
    () => layout.nodes.find((n) => n.id === selectedId) || null,
    [layout.nodes, selectedId]
  );

  const { neighborIds, outgoingTriples, incomingTriples } = useMemo(() => {
    const neighbors = new Set<string>();
    const outgoing: Array<{ edge: GraphEdge; target: GraphNode }> = [];
    const incoming: Array<{ edge: GraphEdge; source: GraphNode }> = [];
    if (!selected) {
      return { neighborIds: neighbors, outgoingTriples: outgoing, incomingTriples: incoming };
    }
    neighbors.add(selected.id);
    for (const e of filteredGraph.edges) {
      const srcNode = layout.nodes[e.src];
      const dstNode = layout.nodes[e.dst];
      if (!srcNode || !dstNode) continue;
      if (srcNode.id === selected.id) {
        neighbors.add(dstNode.id);
        outgoing.push({ edge: e, target: dstNode });
      } else if (dstNode.id === selected.id) {
        neighbors.add(srcNode.id);
        incoming.push({ edge: e, source: srcNode });
      }
    }
    return { neighborIds: neighbors, outgoingTriples: outgoing, incomingTriples: incoming };
  }, [selected, filteredGraph.edges, layout.nodes]);

  const effectiveScale = layout.fitScale * zoom;

  // Stratified, tethered, collision-free hub labels for dense (>28 nodes) mode
  const denseHubLabels = useMemo(() => {
    if (!layout.dense) return [];
    return placeDenseHubLabels(
      layout.nodes,
      effectiveScale,
      layout.worldW,
      layout.worldH,
      selectedId,
      hoveredNodeId,
      neighborIds
    );
  }, [layout.dense, layout.nodes, layout.worldW, layout.worldH, effectiveScale, selectedId, hoveredNodeId, neighborIds]);

  const pillSizesByNode = useMemo(() => {
    const map = new Map<string, { label: string; w: number; h: number }>();
    if (!layout.dense) {
      for (const n of layout.nodes) {
        map.set(n.id, computePillSize(n.title, n.pinned));
      }
    }
    return map;
  }, [layout.dense, layout.nodes]);

  // Precompute edge geometry with exact target perimeter intersections so arrowheads never hide under pills
  const edgeGeometries = useMemo(() => {
    return filteredGraph.edges
      .map((e) => {
        const a = layout.nodes[e.src];
        const b = layout.nodes[e.dst];
        if (!a || !b) return null;

        let sx = a.x;
        let sy = a.y;
        let tx = b.x;
        let ty = b.y;

        if (layout.dense) {
          const dx = b.x - a.x;
          const dy = b.y - a.y;
          const len = Math.max(1, Math.hypot(dx, dy));
          const rA = Math.min(11, 5.5 + a.degree * 0.75) + 2;
          const rB = Math.min(11, 5.5 + b.degree * 0.75) + 6;
          sx = a.x + (dx / len) * Math.min(rA, len * 0.3);
          sy = a.y + (dy / len) * Math.min(rA, len * 0.3);
          tx = b.x - (dx / len) * Math.min(rB, len * 0.4);
          ty = b.y - (dy / len) * Math.min(rB, len * 0.4);
        } else {
          const sa = pillSizesByNode.get(a.id) ?? computePillSize(a.title, a.pinned);
          const sb = pillSizesByNode.get(b.id) ?? computePillSize(b.title, b.pinned);
          const startPt = intersectRectBoundary(b.x, b.y, a.x, a.y, sa.w / 2, sa.h / 2, 2);
          const endPt = intersectRectBoundary(a.x, a.y, b.x, b.y, sb.w / 2, sb.h / 2, 6);
          sx = startPt.x;
          sy = startPt.y;
          tx = endPt.x;
          ty = endPt.y;
        }

        const dx = tx - sx;
        const dy = ty - sy;
        const len = Math.max(1, Math.hypot(dx, dy));
        const mx = (sx + tx) / 2;
        const my = (sy + ty) / 2;
        const curve = layout.dense ? 10 : Math.min(26, Math.max(14, len * 0.1));
        let qx = mx + (-dy / len) * curve;
        let qy = my + (dx / len) * curve;

        // Quadratic Bezier point at t = 0.5 for predicate pill placement
        let lx = 0.25 * sx + 0.5 * qx + 0.25 * tx;
        let ly = 0.25 * sy + 0.5 * qy + 0.25 * ty;

        // Nudge sparse predicate pill away from any node box it might touch
        if (!layout.dense) {
          const relLabel = truncatePredicate(e.rel, 18);
          const halfLW = Math.max(44, relLabel.length * 6.3 + 14) / 2 + 4;
          const halfLH = 10;
          const hitsNode = (px: number, py: number) =>
            layout.nodes.some((other) => {
              const os = pillSizesByNode.get(other.id) ?? computePillSize(other.title, other.pinned);
              return Math.abs(px - other.x) < os.w / 2 + halfLW && Math.abs(py - other.y) < os.h / 2 + halfLH;
            });
          if (hitsNode(lx, ly)) {
            const altQx = mx - (-dy / len) * (curve + 14);
            const altQy = my - (dx / len) * (curve + 14);
            const altLx = 0.25 * sx + 0.5 * altQx + 0.25 * tx;
            const altLy = 0.25 * sy + 0.5 * altQy + 0.25 * ty;
            if (!hitsNode(altLx, altLy)) {
              qx = altQx;
              qy = altQy;
              lx = altLx;
              ly = altLy;
            } else {
              // Shift along edge normal away from crowding
              ly -= 20;
            }
          }
        }

        return { edge: e, a, b, sx, sy, tx, ty, qx, qy, lx, ly };
      })
      .filter((g): g is NonNullable<typeof g> => g !== null);
  }, [filteredGraph.edges, layout.nodes, layout.dense, pillSizesByNode]);

  const activeKinds = useMemo(
    () => Array.from(new Set(layout.nodes.map((n) => n.kind))).sort(),
    [layout.nodes]
  );

  const hasPinnedVisible = useMemo(
    () => layout.nodes.some((n) => n.pinned),
    [layout.nodes]
  );

  const hasActiveFilters =
    activeQuery.length > 0 ||
    queryInput.trim().length > 0 ||
    filterKind !== "all" ||
    filterDomain !== "all" ||
    pinnedOnly;

  function resetAllFilters() {
    setQueryInput("");
    setFilterKind("all");
    setFilterDomain("all");
    setPinnedOnly(false);
    setActionErr(null);
    if (activeQuery !== "") {
      void loadMemory("");
    }
  }

  function handleSort(col: SortColumn) {
    if (sortCol === col) {
      setSortDir((d) => (d === "asc" ? "desc" : "asc"));
    } else {
      setSortCol(col);
      setSortDir(col === "createdAt" || col === "degree" ? "desc" : "asc");
    }
  }

  async function handleCopy(kind: "id" | "content") {
    if (!selected) return;
    const text =
      kind === "id"
        ? selected.recordId !== null
          ? String(selected.recordId)
          : selected.id
        : selected.body
          ? `${selected.title}\n\n${selected.body}`
          : selected.title;
    const ok = await copyToClipboard(text);
    if (ok) {
      setCopiedKey(kind);
      window.setTimeout(() => setCopiedKey((cur) => (cur === kind ? null : cur)), 1600);
    } else {
      setActionErr("Clipboard copy unavailable in this browser context.");
    }
  }

  async function handleTogglePin() {
    if (!selected || selected.recordId === null || actionBusy) return;
    const targetId = selected.recordId;
    const nextPinned = !selected.pinned;
    setActionBusy("pin");
    setActionErr(null);
    try {
      const res = await invoke<Record<string, unknown>>("hive_pane_action", {
        action: "memory_pin",
        args: { id: targetId, pinned: nextPinned },
      });
      if (!res || res.ok !== true || res.changed === false) {
        throw new Error(formatBackendError(res || "pin update rejected"));
      }
      await loadMemory(activeQuery);
    } catch (e) {
      setActionErr(`Pin update failed: ${formatBackendError(e)}`);
    } finally {
      setActionBusy(null);
    }
  }

  async function handleConfirmDelete() {
    if (!selected || selected.recordId === null || actionBusy) return;
    const targetId = selected.recordId;
    setActionBusy("delete");
    setActionErr(null);
    try {
      const res = await invoke<Record<string, unknown>>("hive_pane_action", {
        action: "memory_delete",
        args: { id: targetId },
      });
      if (!res || res.ok !== true || res.deleted === false) {
        throw new Error(formatBackendError(res || "delete rejected"));
      }
      setConfirmDeleteId(null);
      setSelectedId(null);
      await loadMemory(activeQuery);
    } catch (e) {
      setActionErr(`Delete failed: ${formatBackendError(e)}`);
      setConfirmDeleteId(null);
    } finally {
      setActionBusy(null);
    }
  }

  const isFullOffline = hasLoadedOnce && !loading && Boolean(loadErr) && fullGraph.nodes.length === 0;
  const showInitialSkeleton = loading && !hasLoadedOnce;
  const isBackendEmpty =
    hasLoadedOnce && !loading && !loadErr && fullGraph.nodes.length === 0 && activeQuery.length === 0;
  const isNoMatch =
    hasLoadedOnce && !loading && filteredGraph.nodes.length === 0 && !isBackendEmpty && !isFullOffline;

  // Real overview metrics — mathematically consistent, explicit "—" when offline
  const durableCount = typeof stats?.durable_nodes_count === "number" ? stats.durable_nodes_count : null;
  const vecCount = typeof stats?.vector_count === "number" ? stats.vector_count : 0;
  const vecEnabled = stats?.vector_enabled === true;
  const vecPartial =
    vecEnabled && durableCount !== null && durableCount > 0 && vecCount < durableCount;

  const metricTotalNodes = durableCount !== null ? String(durableCount) : "—";
  const metricRecordsSub = isFullOffline
    ? "— shown"
    : visibleGraphOnlyCount > 0
      ? `${visibleRecordCount} shown · +${visibleGraphOnlyCount} ref`
      : `${visibleRecordCount} shown`;

  const metricTotalEdges = typeof stats?.edges_count === "number" ? String(stats.edges_count) : "—";
  const metricEdgesSub = isFullOffline ? "— visible" : `${filteredGraph.edges.length} visible`;

  const metricDomainCount =
    stats?.domain_counts && typeof stats.domain_counts === "object"
      ? String(Object.keys(stats.domain_counts).length)
      : !isFullOffline && availableDomains.length > 0
        ? String(availableDomains.length)
        : "—";
  const metricDomainsSub = isFullOffline ? "— loaded" : `${availableDomains.length} loaded`;

  const metricPinnedCount =
    typeof stats?.pinned_count === "number"
      ? String(stats.pinned_count)
      : hasLoadedOnce && !isFullOffline
        ? String(loadedPinnedCount)
        : "—";
  const metricPinnedSub = isFullOffline ? "— in view" : `${visiblePinnedCount} in view`;

  const indexHealthText =
    typeof stats?.vector_enabled === "boolean"
      ? stats.vector_enabled
        ? durableCount === 0
          ? "FTS5 + vec0"
          : `FTS5 + vec0 (${typeof stats.vector_coverage_pct === "number" ? `${stats.vector_coverage_pct}%` : "on"})`
        : "FTS5 only"
      : searchEngine
        ? searchEngine
        : "—";

  const indexSubText = isFullOffline
    ? "—"
    : typeof stats?.vector_enabled === "boolean"
      ? stats.vector_enabled
        ? durableCount === 0
          ? "ready · 0 vectors"
          : vecPartial
            ? `${vecCount}/${durableCount} vectorized · rest FTS5`
            : `${vecCount}/${durableCount ?? vecCount} vectorized`
        : stats.vector_reason || "vector extension unavailable"
      : "—";

  const viewTransform = `translate(${(stageSize.w / 2 + pan.x).toFixed(1)} ${(stageSize.h / 2 + pan.y).toFixed(1)}) scale(${effectiveScale.toFixed(4)}) translate(${(-layout.worldW / 2).toFixed(1)} ${(-layout.worldH / 2).toFixed(1)})`;

  // Hide top error banner when full-pane offline view is already showing the error (avoids duplicate error wall)
  const inlineBannerErr = actionErr || (!isFullOffline ? loadErr : null);

  const paneStatus = isFullOffline
    ? "error"
    : loadErr || vecPartial
      ? "warn"
      : "live";
  const paneStatusLabel = isFullOffline
    ? "OFFLINE"
    : loadErr
      ? "DEGRADED"
      : vecPartial
        ? "VEC0 PARTIAL"
        : vecEnabled
          ? "VEC0 LIVE"
          : "FTS5 LIVE";

  const paneSubtitle = isFullOffline
    ? "Backend connection unavailable"
    : activeQuery
      ? `Search: "${activeQuery}"`
      : "Semantic Memory & Knowledge Graph";

  return (
    <PaneShell
      title="BUTTERSAUCE · MEMORY OVERVIEW"
      subtitle={paneSubtitle}
      status={paneStatus}
      statusLabel={paneStatusLabel}
      headerActions={
        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
          <div className="mem-segmented" role="group" aria-label="View mode">
            <button
              type="button"
              data-testid="mode-graph"
              className={`mem-seg-btn${viewMode === "graph" ? " active" : ""}`}
              aria-pressed={viewMode === "graph"}
              onClick={() => setViewMode("graph")}
            >
              <Network size={12} /> Graph
            </button>
            <button
              type="button"
              data-testid="mode-table"
              className={`mem-seg-btn${viewMode === "table" ? " active" : ""}`}
              aria-pressed={viewMode === "table"}
              onClick={() => setViewMode("table")}
            >
              <List size={12} /> Table
            </button>
          </div>
          <button
            type="button"
            data-testid="memory-refresh"
            className="hud-btn mem-ui-btn"
            aria-label="Refresh memory"
            title="Refresh memory"
            onClick={() => {
              setActionErr(null);
              void loadMemory(activeQuery);
            }}
            disabled={loading}
          >
            <RefreshCw size={12} />
          </button>
        </div>
      }
    >
      <div className="mem-workbench">
        {/* Slim Single-Row Overview Telemetry Strip (never wraps to 2 tall rows at 960px) */}
        <div className="mem-metrics-bar" data-testid="memory-metrics">
          <div className="mem-metric-tile">
            <div className="mem-metric-top">
              <span className="mem-metric-label">Records</span>
              <span className="mem-metric-val" data-testid="metric-total-nodes">
                {metricTotalNodes}
              </span>
            </div>
            <span className="mem-metric-sub">{metricRecordsSub}</span>
          </div>
          <div className="mem-metric-tile">
            <div className="mem-metric-top">
              <span className="mem-metric-label">Edges</span>
              <span className="mem-metric-val" data-testid="metric-total-edges">
                {metricTotalEdges}
              </span>
            </div>
            <span className="mem-metric-sub">{metricEdgesSub}</span>
          </div>
          <div className="mem-metric-tile">
            <div className="mem-metric-top">
              <span className="mem-metric-label">Domains</span>
              <span className="mem-metric-val" data-testid="metric-domains">
                {metricDomainCount}
              </span>
            </div>
            <span className="mem-metric-sub">{metricDomainsSub}</span>
          </div>
          <div className="mem-metric-tile">
            <div className="mem-metric-top">
              <span className="mem-metric-label">Pinned</span>
              <span className="mem-metric-val" data-testid="metric-pinned">
                {metricPinnedCount}
              </span>
            </div>
            <span className="mem-metric-sub" data-testid="metric-pinned-sub">
              {metricPinnedSub}
            </span>
          </div>
          <div className="mem-metric-tile mem-metric-wide">
            <div className="mem-metric-top">
              <span className="mem-metric-label">Index</span>
              <span
                className={`mem-metric-val mem-metric-val-sm${vecPartial ? " warn" : ""}`}
                data-testid="metric-index-health"
              >
                {indexHealthText}
              </span>
            </div>
            <span className="mem-metric-sub" title={indexSubText}>
              {indexSubText}
            </span>
          </div>
        </div>

        {/* Inline Non-Blocking Error Banner (only for action errors or degraded partial errors) */}
        {inlineBannerErr ? (
          <div className="mem-error-banner" role="alert" data-testid="memory-error-banner">
            <AlertTriangle size={14} color="#f87171" style={{ flexShrink: 0 }} />
            <span className="mem-error-text">{inlineBannerErr}</span>
            <div style={{ display: "flex", gap: 6, flexShrink: 0 }}>
              <button
                type="button"
                data-testid="memory-error-retry"
                className="hud-btn mem-ui-btn"
                onClick={() => {
                  setActionErr(null);
                  void loadMemory(activeQuery);
                }}
              >
                <RefreshCw size={11} /> Retry
              </button>
              {actionErr ? (
                <button
                  type="button"
                  data-testid="memory-error-dismiss"
                  className="hud-btn mem-ui-btn"
                  aria-label="Dismiss error"
                  onClick={() => setActionErr(null)}
                >
                  <X size={11} />
                </button>
              ) : null}
            </div>
          </div>
        ) : null}

        {/* Search & Filter Toolbar */}
        <div className={`mem-toolbar${isFullOffline ? " mem-offline-dim" : ""}`}>
          <form
            data-testid="memory-search-form"
            className="mem-search-form"
            onSubmit={(e) => {
              e.preventDefault();
              void loadMemory(queryInput);
            }}
          >
            <div className="mem-search-wrap">
              <Search size={13} className="mem-search-icon" />
              <input
                ref={searchInputRef}
                data-testid="memory-search-input"
                className="hud-input mem-search-input"
                value={queryInput}
                disabled={isFullOffline}
                onChange={(e) => setQueryInput(e.target.value)}
                placeholder="Search semantic memory… (press / to focus)"
                aria-label="Search semantic memory"
              />
              {queryInput.length > 0 ? (
                <button
                  type="button"
                  data-testid="memory-search-clear"
                  className="mem-input-clear"
                  aria-label="Clear search"
                  title="Clear search"
                  onClick={() => {
                    setQueryInput("");
                    void loadMemory("");
                    searchInputRef.current?.focus();
                  }}
                >
                  <X size={12} />
                </button>
              ) : null}
            </div>
            <button
              type="submit"
              data-testid="memory-search-submit"
              className="hud-btn mem-ui-btn primary"
              disabled={isFullOffline}
            >
              Search
            </button>
          </form>

          <div className="mem-filter-controls">
            <select
              data-testid="memory-domain-filter"
              aria-label="Filter by domain"
              className="mem-select"
              value={filterDomain}
              disabled={isFullOffline}
              onChange={(e) => setFilterDomain(e.target.value)}
            >
              <option value="all">
                {isFullOffline ? "All domains (—)" : `All domains (${availableDomains.length})`}
              </option>
              {availableDomains.map((dom) => (
                <option key={dom} value={dom}>
                  {dom}
                </option>
              ))}
            </select>

            <button
              type="button"
              data-testid="memory-pinned-toggle"
              className={`hud-btn mem-ui-btn${pinnedOnly ? " primary" : ""}`}
              aria-pressed={pinnedOnly}
              disabled={isFullOffline}
              onClick={() => setPinnedOnly((p) => !p)}
            >
              <Pin size={12} /> Pinned ({isFullOffline ? "—" : loadedPinnedCount})
            </button>

            <button
              type="button"
              data-testid="memory-reset-filters"
              className="hud-btn mem-ui-btn"
              disabled={isFullOffline || !hasActiveFilters}
              onClick={resetAllFilters}
            >
              <RotateCcw size={12} /> Reset
            </button>
          </div>
        </div>

        {/* Kind Filter Chips with Live Counts */}
        <div
          className={`mem-kind-row${isFullOffline ? " mem-offline-dim" : ""}`}
          data-testid="memory-kind-filters"
          role="group"
          aria-label="Filter by kind"
        >
          {kindChipList.map((k) => {
            const count = kindCounts[k] || 0;
            const active = filterKind === k;
            const dotColor = k === "all" ? "#94a3b8" : KIND_COLOR[k] || "#7dd3fc";
            return (
              <button
                key={k}
                type="button"
                data-testid={`kind-chip-${k}`}
                className={`mem-kind-chip${active ? " active" : ""}`}
                aria-pressed={active}
                disabled={isFullOffline}
                onClick={() => setFilterKind(k)}
              >
                <span className="mem-kind-dot" style={{ background: dotColor }} />
                <span>{k === "all" ? "All" : k}</span>
                <span className="mem-kind-count">{isFullOffline ? "—" : count}</span>
              </button>
            );
          })}
        </div>

        {/* Main Workspace: Graph or Table + Optional Inspector Drawer */}
        <div className={`mem-workspace${selected ? " with-inspector" : ""}`}>
          <div className="mem-main-panel">
            {showInitialSkeleton ? (
              <div className="mem-skeleton" data-testid="memory-loading">
                <div className="mem-skel-bar" style={{ width: "42%" }} />
                <div className="mem-skel-bar" style={{ width: "78%" }} />
                <div className="mem-skel-bar" style={{ width: "61%" }} />
              </div>
            ) : isFullOffline ? (
              <div className="mem-empty-state" data-testid="memory-state-error">
                <AlertTriangle size={26} color="#f87171" />
                <div className="mem-empty-title">Memory backend unreachable</div>
                <div className="mem-empty-desc">
                  Unable to reach the local buttersauce-hive memory endpoints. Verify that buttersauce-hive is running and retry.
                </div>
                <button
                  type="button"
                  data-testid="memory-error-retry"
                  className="hud-btn mem-ui-btn primary"
                  onClick={() => void loadMemory(activeQuery)}
                >
                  <RefreshCw size={12} /> Retry connection
                </button>
                <details className="mem-diag-details">
                  <summary>Technical details</summary>
                  <pre className="mem-diag-pre">{loadErr}</pre>
                </details>
              </div>
            ) : isBackendEmpty ? (
              <div className="mem-empty-state" data-testid="memory-state-empty">
                <Brain size={26} color="#5b8def" />
                <div className="mem-empty-title">Memory store is empty</div>
                <div className="mem-empty-desc">
                  No durable semantic records or knowledge-graph triples are stored in this workspace yet.
                </div>
              </div>
            ) : isNoMatch ? (
              <div className="mem-empty-state" data-testid="memory-state-nomatch">
                <Search size={24} color="#94a3b8" />
                <div className="mem-empty-title">No matching memory records</div>
                <div className="mem-empty-desc">
                  {activeQuery
                    ? `No records matched "${activeQuery}" under the active filters.`
                    : "Current kind, domain, or pinned filters excluded all loaded records."}
                </div>
                <button type="button" className="hud-btn mem-ui-btn primary" onClick={resetAllFilters}>
                  <RotateCcw size={12} /> Reset filters
                </button>
              </div>
            ) : viewMode === "graph" ? (
              <div
                ref={stageRef}
                data-testid="memory-graph-stage"
                className="mem-graph-stage"
                onWheel={(e) => {
                  e.preventDefault();
                  setZoom((z) => Math.max(0.35, Math.min(3.2, z + (e.deltaY < 0 ? 0.14 : -0.14))));
                }}
                onPointerDown={(e) => {
                  if ((e.target as HTMLElement).closest("button")) return;
                  dragMovedRef.current = false;
                  setDrag({ sx: e.clientX, sy: e.clientY, px: pan.x, py: pan.y });
                }}
                onPointerMove={(e) => {
                  if (!drag) return;
                  const dx = e.clientX - drag.sx;
                  const dy = e.clientY - drag.sy;
                  if (Math.hypot(dx, dy) > 3) dragMovedRef.current = true;
                  setPan({ x: drag.px + dx, y: drag.py + dy });
                }}
                onPointerUp={() => setDrag(null)}
                onPointerLeave={() => setDrag(null)}
                onClick={(e) => {
                  if (dragMovedRef.current) return;
                  if ((e.target as HTMLElement).closest("[data-node-id]")) return;
                  if ((e.target as HTMLElement).closest("button")) return;
                  setSelectedId(null);
                }}
              >
                <svg
                  viewBox={`0 0 ${stageSize.w} ${stageSize.h}`}
                  className="mem-svg"
                  role="img"
                  aria-label="Semantic Memory Knowledge Graph"
                  data-dense={layout.dense ? "true" : "false"}
                >
                  <defs>
                    <pattern id="memDotGrid" width="24" height="24" patternUnits="userSpaceOnUse">
                      <circle cx="1" cy="1" r="0.85" fill="rgba(148, 163, 184, 0.09)" />
                    </pattern>
                    <marker
                      id="memArrow"
                      viewBox="0 0 10 10"
                      refX="8.5"
                      refY="5"
                      markerWidth="6"
                      markerHeight="6"
                      orient="auto"
                    >
                      <path d="M 1 1.5 L 9 5 L 1 8.5 z" fill="rgba(148, 163, 184, 0.72)" />
                    </marker>
                    <marker
                      id="memArrowActive"
                      viewBox="0 0 10 10"
                      refX="8.5"
                      refY="5"
                      markerWidth="7"
                      markerHeight="7"
                      orient="auto"
                    >
                      <path d="M 1 1.5 L 9 5 L 1 8.5 z" fill="#38bdf8" />
                    </marker>
                  </defs>

                  <rect width={stageSize.w} height={stageSize.h} fill="url(#memDotGrid)" />

                  <g transform={viewTransform} data-testid="graph-viewport">
                    {/* Layer 1: Directed triple edges terminating cleanly at target perimeter */}
                    {edgeGeometries.map(({ edge: e, a, b, sx, sy, tx, ty, qx, qy }) => {
                      const isConnected =
                        selected !== null && (selected.id === a.id || selected.id === b.id);
                      const isHovered = hoveredEdgeId === e.id;
                      const isHot = isConnected || isHovered;
                      const dimmed = selected !== null && !isConnected && !isHovered;

                      return (
                        <g
                          key={e.id}
                          style={{ opacity: dimmed ? 0.14 : 1 }}
                          onMouseEnter={() => setHoveredEdgeId(e.id)}
                          onMouseLeave={() => setHoveredEdgeId((cur) => (cur === e.id ? null : cur))}
                        >
                          <path
                            d={`M ${sx.toFixed(1)} ${sy.toFixed(1)} Q ${qx.toFixed(1)} ${qy.toFixed(1)} ${tx.toFixed(1)} ${ty.toFixed(1)}`}
                            fill="none"
                            stroke={
                              isHot
                                ? "#38bdf8"
                                : layout.dense
                                  ? "rgba(148, 163, 184, 0.22)"
                                  : "rgba(148, 163, 184, 0.36)"
                            }
                            strokeWidth={isHot ? 1.8 : layout.dense ? 0.85 : 1.15}
                            markerEnd={isHot ? "url(#memArrowActive)" : "url(#memArrow)"}
                          />
                        </g>
                      );
                    })}

                    {/* Layer 2: Nodes (dynamic pills in sparse mode, clustered circles in dense mode) */}
                    {layout.nodes.map((n) => {
                      const col = KIND_COLOR[n.kind] || "#7dd3fc";
                      const isSel = selected?.id === n.id;
                      const isNeighbor = selected !== null && neighborIds.has(n.id);
                      const isDimmed = selected !== null && !isNeighbor;

                      if (layout.dense) {
                        const r = Math.min(11, 5.5 + n.degree * 0.75);
                        return (
                          <g
                            key={n.id}
                            data-node-id={n.id}
                            data-testid={`graph-node-${n.id}`}
                            data-dimmed={isDimmed ? "true" : "false"}
                            transform={`translate(${n.x.toFixed(1)}, ${n.y.toFixed(1)})`}
                            style={{ cursor: "pointer", opacity: isDimmed ? 0.2 : 1 }}
                            onMouseEnter={() => setHoveredNodeId(n.id)}
                            onMouseLeave={() => setHoveredNodeId((cur) => (cur === n.id ? null : cur))}
                            onClick={(ev) => {
                              ev.stopPropagation();
                              setSelectedId(n.id);
                            }}
                          >
                            {isSel ? (
                              <circle r={r + 5} fill="none" stroke="#f8fafc" strokeWidth={1.8} />
                            ) : null}
                            <circle
                              r={r}
                              fill={col}
                              fillOpacity={isSel || isNeighbor ? 0.96 : 0.82}
                              stroke={n.pinned ? "var(--accent)" : "var(--bg-canvas)"}
                              strokeWidth={n.pinned ? 1.8 : 1.2}
                            />
                          </g>
                        );
                      }

                      const ps = pillSizesByNode.get(n.id) ?? computePillSize(n.title, n.pinned);
                      const pillW = ps.w;
                      return (
                        <g
                          key={n.id}
                          data-node-id={n.id}
                          data-testid={`graph-node-${n.id}`}
                          data-dimmed={isDimmed ? "true" : "false"}
                          transform={`translate(${n.x.toFixed(1)}, ${n.y.toFixed(1)})`}
                          style={{ cursor: "pointer", opacity: isDimmed ? 0.22 : 1 }}
                          onMouseEnter={() => setHoveredNodeId(n.id)}
                          onMouseLeave={() => setHoveredNodeId((cur) => (cur === n.id ? null : cur))}
                          onClick={(ev) => {
                            ev.stopPropagation();
                            setSelectedId(n.id);
                          }}
                        >
                          {/* Preserve neighbor kind-border identity; give selected node a crisp outer halo */}
                          {isSel ? (
                            <rect
                              x={-pillW / 2 - 2.5}
                              y={-16.5}
                              width={pillW + 5}
                              height={33}
                              rx={8}
                              fill="none"
                              stroke="#f8fafc"
                              strokeOpacity={0.9}
                              strokeWidth={1.4}
                            />
                          ) : null}
                          <rect
                            x={-pillW / 2}
                            y={-14}
                            width={pillW}
                            height={28}
                            rx={6}
                            fill={isSel ? "var(--mem-node-sel)" : "var(--mem-node-fill)"}
                            stroke={col}
                            strokeOpacity={isSel || isNeighbor ? 0.98 : 0.58}
                            strokeWidth={isSel ? 1.6 : isNeighbor ? 1.45 : 1.0}
                          />
                          <circle cx={-pillW / 2 + 11} cy={0} r={3.8} fill={col} />
                          <text
                            x={-pillW / 2 + 21}
                            y={3.8}
                            fill={isSel ? "#f8fafc" : "#e2e8f0"}
                            fontSize="11"
                            fontWeight={isSel ? "600" : "500"}
                            fontFamily="var(--font-sans)"
                          >
                            {ps.label}
                          </text>
                          {/* Distinct miniature pin glyph (never reuses a Skill-colored circle) */}
                          {n.pinned ? (
                            <g
                              transform={`translate(${(pillW / 2 - 14).toFixed(1)}, -5.5) scale(0.46)`}
                              fill="none"
                              stroke="#cbd5e1"
                              strokeWidth="2.2"
                              strokeLinecap="round"
                              strokeLinejoin="round"
                              aria-label="Pinned"
                            >
                              <path d="M12 17v5" />
                              <path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z" />
                            </g>
                          ) : null}
                        </g>
                      );
                    })}

                    {/* Layer 3 (Dense Mode): Tethered, pill-backed, dot-avoiding stratified hub labels */}
                    {layout.dense
                      ? denseHubLabels.map((lbl) => {
                        const invScale = Math.min(2.5, 1 / Math.max(0.24, effectiveScale));
                        const fontPx = 10.5 * invScale;
                        const isDimmed = selected !== null && !neighborIds.has(lbl.nodeId);
                        return (
                          <g
                            key={`hub-lbl-${lbl.nodeId}`}
                            data-testid={`dense-hub-label-${lbl.nodeId}`}
                            style={{ pointerEvents: "none", opacity: isDimmed ? 0.2 : 1 }}
                          >
                            <line
                              x1={lbl.anchorX.toFixed(1)}
                              y1={lbl.anchorY.toFixed(1)}
                              x2={lbl.tetherX.toFixed(1)}
                              y2={lbl.tetherY.toFixed(1)}
                              stroke={lbl.color}
                              strokeOpacity={0.55}
                              strokeWidth={(1.0 * invScale).toFixed(2)}
                            />
                            <rect
                              x={lbl.boxX.toFixed(1)}
                              y={lbl.boxY.toFixed(1)}
                              width={lbl.boxW.toFixed(1)}
                              height={lbl.boxH.toFixed(1)}
                              rx={(4 * invScale).toFixed(1)}
                              fill="var(--mem-pill-bg)"
                              stroke={lbl.isSelected ? "var(--accent)" : lbl.color}
                              strokeOpacity={lbl.isSelected ? 0.95 : 0.55}
                              strokeWidth={(0.9 * invScale).toFixed(2)}
                            />
                            <text
                              x={(lbl.boxX + lbl.boxW / 2).toFixed(1)}
                              y={(lbl.boxY + lbl.boxH * 0.68).toFixed(1)}
                              textAnchor="middle"
                              fill="var(--text-primary)"
                              fontSize={fontPx.toFixed(1)}
                              fontWeight={lbl.isSelected ? "600" : "500"}
                              fontFamily="var(--font-sans)"
                            >
                              {lbl.text}
                            </text>
                          </g>
                        );
                      })
                      : null}

                    {/* Layer 4 (Top): Active/hovered edge predicate pills (never occluded behind nodes) */}
                    {edgeGeometries.map(({ edge: e, a, b, lx, ly }) => {
                      const isConnected =
                        selected !== null && (selected.id === a.id || selected.id === b.id);
                      const isHovered = hoveredEdgeId === e.id;
                      if (!isConnected && !isHovered) return null;

                      const relLabel = truncatePredicate(e.rel, 18);
                      const labelW = Math.max(44, relLabel.length * 6.3 + 14);
                      return (
                        <g
                          key={`pred-${e.id}`}
                          data-testid="edge-predicate-label"
                          style={{ pointerEvents: "none" }}
                        >
                          <rect
                            x={(lx - labelW / 2).toFixed(1)}
                            y={(ly - 9).toFixed(1)}
                            width={labelW}
                            height={18}
                            rx={4}
                            fill="var(--bg-canvas)"
                            stroke="rgba(56, 189, 248, 0.68)"
                            strokeWidth={0.95}
                          />
                          <text
                            x={lx.toFixed(1)}
                            y={(ly + 3).toFixed(1)}
                            textAnchor="middle"
                            fill="#bae6fd"
                            fontSize="9.5"
                            fontFamily="var(--font-mono)"
                          >
                            {relLabel}
                          </text>
                        </g>
                      );
                    })}
                  </g>
                </svg>

                {/* Graph Controls Bar: standard [-] left / [+] right */}
                <div className="memory-controls" data-testid="memory-graph-controls">
                  <span className="mem-zoom-readout" data-testid="graph-zoom-readout">
                    {Math.round(effectiveScale * 100)}%
                  </span>
                  <button
                    type="button"
                    data-testid="graph-zoom-out"
                    className="hud-btn mem-ui-btn mem-icon-sm"
                    title="Zoom out"
                    aria-label="Zoom out"
                    onClick={() => setZoom((z) => Math.max(0.35, Number((z - 0.25).toFixed(2))))}
                  >
                    <Minus size={13} />
                  </button>
                  <button
                    type="button"
                    data-testid="graph-zoom-in"
                    className="hud-btn mem-ui-btn mem-icon-sm"
                    title="Zoom in"
                    aria-label="Zoom in"
                    onClick={() => setZoom((z) => Math.min(3.2, Number((z + 0.25).toFixed(2))))}
                  >
                    <Plus size={13} />
                  </button>
                  <button
                    type="button"
                    data-testid="graph-fit"
                    className="hud-btn mem-ui-btn"
                    title="Fit to view"
                    onClick={() => {
                      setZoom(1.0);
                      setPan({ x: 0, y: 0 });
                    }}
                  >
                    <Maximize2 size={12} /> Fit
                  </button>
                  <button
                    type="button"
                    data-testid="graph-zoom-1to1"
                    className="hud-btn mem-mono-btn"
                    title="1:1 scale"
                    onClick={() => {
                      setZoom(Number((1 / Math.max(0.2, layout.fitScale)).toFixed(2)));
                      setPan({ x: 0, y: 0 });
                    }}
                  >
                    1:1
                  </button>
                  <button
                    type="button"
                    data-testid="graph-reset-pan"
                    className="hud-btn mem-ui-btn mem-icon-sm"
                    title="Reset pan"
                    aria-label="Reset pan"
                    onClick={() => setPan({ x: 0, y: 0 })}
                  >
                    <RotateCcw size={12} />
                  </button>
                </div>

                {/* Kind Legend */}
                {activeKinds.length > 0 ? (
                  <div className="memory-legend" data-testid="memory-legend">
                    {activeKinds.map((k) => (
                      <span key={k} className="memory-legend-item">
                        <i style={{ background: KIND_COLOR[k] || "#7dd3fc" }} />
                        {k}
                      </span>
                    ))}
                    {hasPinnedVisible ? (
                      <span className="memory-legend-item mem-legend-sep">
                        <Pin size={10} color="#cbd5e1" />
                        pinned
                      </span>
                    ) : null}
                    {layout.dense ? (
                      <span className="mem-dense-tag">Clustered ({layout.nodes.length})</span>
                    ) : null}
                  </div>
                ) : null}
              </div>
            ) : (
              /* Table / List Overview Mode */
              <div className="mem-table-wrap" data-testid="memory-table-wrap">
                <table className="mem-table" data-testid="memory-table">
                  <colgroup>
                    <col style={{ width: "112px" }} />
                    <col />
                    <col style={{ width: "108px" }} />
                    <col style={{ width: "148px" }} />
                    <col style={{ width: "78px" }} />
                  </colgroup>
                  <thead>
                    <tr>
                      {(
                        [
                          ["kind", "Kind", false],
                          ["title", "Label / Snippet", false],
                          ["domain", "Domain", false],
                          ["createdAt", "Timestamp", false],
                          ["degree", "Links", true],
                        ] as Array<[SortColumn, string, boolean]>
                      ).map(([col, label, alignRight]) => {
                        const active = sortCol === col;
                        return (
                          <th key={col} scope="col" className={alignRight ? "num" : ""}>
                            <button
                              type="button"
                              data-testid={`sort-${col}`}
                              className={`mem-sort-btn${active ? " active" : ""}${alignRight ? " num" : ""}`}
                              onClick={() => handleSort(col)}
                            >
                              <span>{label}</span>
                              {active ? (
                                sortDir === "asc" ? (
                                  <ArrowUp size={11} />
                                ) : (
                                  <ArrowDown size={11} />
                                )
                              ) : (
                                <ArrowUpDown size={10} className="mem-sort-idle" />
                              )}
                            </button>
                          </th>
                        );
                      })}
                    </tr>
                  </thead>
                  <tbody>
                    {sortedNodes.map((n) => {
                      const col = KIND_COLOR[n.kind] || "#7dd3fc";
                      const isSel = selected?.id === n.id;
                      return (
                        <tr
                          key={n.id}
                          data-testid={`table-row-${n.id}`}
                          className={isSel ? "selected" : ""}
                          onClick={() => setSelectedId(n.id)}
                        >
                          <td>
                            <span
                              className="mem-kind-badge"
                              style={{ borderColor: col, color: col }}
                            >
                              {n.pinned ? <Pin size={10} /> : null}
                              {n.kind}
                            </span>
                          </td>
                          <td className="mem-cell-main">
                            <div className="mem-cell-title">{n.title}</div>
                            {n.body ? (
                              <div className="mem-cell-snippet" title={n.body}>
                                {n.body}
                              </div>
                            ) : null}
                          </td>
                          <td className="mem-mono">{n.domain}</td>
                          <td className="mem-mono mem-tabular">{formatTimestamp(n.createdAt)}</td>
                          <td className="mem-mono mem-tabular mem-num">{n.degree}</td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </div>

          {/* Node Inspector Drawer */}
          {selected ? (
            <aside className="mem-inspector" data-testid="memory-inspector" aria-label="Node inspector">
              <div className="mem-inspector-head">
                <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0 }}>
                  <span
                    className="mem-kind-badge"
                    style={{
                      borderColor: KIND_COLOR[selected.kind] || "#7dd3fc",
                      color: KIND_COLOR[selected.kind] || "#7dd3fc",
                    }}
                  >
                    {selected.kind}
                  </span>
                  {selected.pinned ? (
                    <span className="mem-pinned-badge" data-testid="inspector-pinned-badge">
                      <Pin size={10} /> PINNED
                    </span>
                  ) : null}
                </div>
                <button
                  type="button"
                  data-testid="inspector-close"
                  className="hud-icon-btn"
                  aria-label="Close inspector"
                  title="Close inspector (Esc)"
                  onClick={() => setSelectedId(null)}
                >
                  <X size={13} />
                </button>
              </div>

              <h3 className="mem-inspector-title" data-testid="inspector-title">
                {selected.title}
              </h3>

              {/* Metadata Grid */}
              <dl className="mem-meta-grid">
                <div>
                  <dt>ID</dt>
                  <dd className="mem-mono mem-tabular" data-testid="inspector-id">
                    {selected.recordId !== null ? `#${selected.recordId}` : selected.id}
                  </dd>
                </div>
                <div>
                  <dt>Domain</dt>
                  <dd className="mem-mono">{selected.domain}</dd>
                </div>
                <div>
                  <dt>Created</dt>
                  <dd className="mem-mono mem-tabular">{formatTimestamp(selected.createdAt)}</dd>
                </div>
                <div>
                  <dt>Source</dt>
                  <dd className="mem-mono">{selected.source ?? "—"}</dd>
                </div>
                <div>
                  <dt>Links</dt>
                  <dd className="mem-mono mem-tabular">
                    {selected.inDegree} in · {selected.outDegree} out
                  </dd>
                </div>
                <div>
                  <dt>Recall</dt>
                  <dd className="mem-mono mem-tabular">
                    {!activeQuery
                      ? "browse"
                      : selected.via
                        ? selected.score !== undefined
                          ? `${selected.via} (${selected.score.toFixed(3)})`
                          : selected.via
                        : "—"}
                  </dd>
                </div>
              </dl>

              {/* Safe Utility Actions (single clean row) */}
              <div className="mem-inspector-actions">
                <button
                  type="button"
                  data-testid="inspector-copy-id"
                  className="hud-btn mem-ui-btn"
                  onClick={() => void handleCopy("id")}
                >
                  {copiedKey === "id" ? <Check size={12} color="#34d399" /> : <Copy size={12} />}
                  {copiedKey === "id" ? "Copied ID" : "Copy ID"}
                </button>
                <button
                  type="button"
                  data-testid="inspector-copy-content"
                  className="hud-btn mem-ui-btn"
                  onClick={() => void handleCopy("content")}
                >
                  {copiedKey === "content" ? (
                    <Check size={12} color="#34d399" />
                  ) : (
                    <Copy size={12} />
                  )}
                  {copiedKey === "content" ? "Copied" : "Copy Content"}
                </button>
                <button
                  type="button"
                  data-testid="inspector-pin"
                  className={`hud-btn mem-ui-btn${selected.pinned ? " primary" : ""}`}
                  disabled={selected.recordId === null || actionBusy !== null}
                  title={
                    selected.recordId === null
                      ? "Graph-only entity cannot be pinned directly"
                      : selected.pinned
                        ? "Unpin memory record"
                        : "Pin memory record"
                  }
                  onClick={() => void handleTogglePin()}
                >
                  {selected.pinned ? <PinOff size={12} /> : <Pin size={12} />}
                  {actionBusy === "pin" ? "Saving…" : selected.pinned ? "Unpin" : "Pin"}
                </button>
              </div>

              {/* Scrollable Content Body */}
              <div className="mem-inspector-section">
                <div className="mem-section-label">Content</div>
                <div className="mem-inspector-body" data-testid="inspector-body">
                  {selected.body || "No detailed body stored."}
                </div>
              </div>

              {/* Clickable Outgoing & Incoming Triples (uniform predicate column + › affordance) */}
              <div className="mem-inspector-section">
                <div className="mem-section-label">
                  Outgoing Triples ({outgoingTriples.length})
                </div>
                {outgoingTriples.length > 0 ? (
                  <div className="mem-triple-list">
                    {outgoingTriples.map(({ edge, target }, idx) => (
                      <button
                        key={edge.id}
                        type="button"
                        data-testid={`triple-out-${idx}`}
                        className="mem-triple-btn"
                        onClick={() => setSelectedId(target.id)}
                      >
                        <span className="mem-triple-pred">{edge.rel}</span>
                        <ArrowRight size={11} style={{ flexShrink: 0, color: "#94a3b8" }} />
                        <span className="mem-triple-node">{target.title}</span>
                        <ChevronRight size={12} className="mem-triple-chev" />
                      </button>
                    ))}
                  </div>
                ) : (
                  <div className="mem-muted-note">No outgoing triples.</div>
                )}
              </div>

              <div className="mem-inspector-section">
                <div className="mem-section-label">
                  Incoming Triples ({incomingTriples.length})
                </div>
                {incomingTriples.length > 0 ? (
                  <div className="mem-triple-list">
                    {incomingTriples.map(({ edge, source }, idx) => (
                      <button
                        key={edge.id}
                        type="button"
                        data-testid={`triple-in-${idx}`}
                        className="mem-triple-btn"
                        onClick={() => setSelectedId(source.id)}
                      >
                        <span className="mem-triple-pred">{edge.rel}</span>
                        <ArrowRight size={11} style={{ flexShrink: 0, color: "#94a3b8" }} />
                        <span className="mem-triple-node">{source.title}</span>
                        <ChevronRight size={12} className="mem-triple-chev" />
                      </button>
                    ))}
                  </div>
                ) : (
                  <div className="mem-muted-note">No incoming triples.</div>
                )}
              </div>

              {/* Separated Danger Footer (Delete + inline 2-step confirmation) */}
              <div className="mem-inspector-danger">
                {confirmDeleteId === selected.id ? (
                  <div className="mem-delete-confirm" data-testid="inspector-delete-confirm-bar">
                    <span className="mem-delete-prompt">Delete record permanently?</span>
                    <div style={{ display: "flex", gap: 6 }}>
                      <button
                        type="button"
                        data-testid="inspector-delete-cancel"
                        className="hud-btn mem-ui-btn"
                        disabled={actionBusy !== null}
                        onClick={() => setConfirmDeleteId(null)}
                      >
                        Cancel
                      </button>
                      <button
                        type="button"
                        data-testid="inspector-delete-confirm"
                        className="hud-btn mem-ui-btn danger"
                        disabled={actionBusy !== null}
                        onClick={() => void handleConfirmDelete()}
                      >
                        {actionBusy === "delete" ? "Deleting…" : "Confirm Delete"}
                      </button>
                    </div>
                  </div>
                ) : (
                  <button
                    type="button"
                    data-testid="inspector-delete"
                    className="hud-btn mem-ui-btn danger"
                    disabled={selected.recordId === null || actionBusy !== null}
                    title={
                      selected.recordId === null
                        ? "Graph-only entity cannot be deleted directly"
                        : "Delete memory record"
                    }
                    onClick={() => setConfirmDeleteId(selected.id)}
                  >
                    <Trash2 size={12} /> Delete record
                  </button>
                )}
              </div>
            </aside>
          ) : null}
        </div>
      </div>
    </PaneShell>
  );
}
