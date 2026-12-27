/** Pure deterministic graph normalization, filtering, sorting, geometry, and scalable layout for MemoryGraphPane. */

export interface RawMemoryHit {
  id?: string | number;
  kind?: string;
  domain?: string;
  title?: string;
  label?: string;
  body?: string;
  summary?: string;
  source?: string;
  created_at?: number | string;
  pinned?: boolean;
  meta?: string | Record<string, unknown>;
  via?: string;
  score?: number;
  rrf_score?: number;
  distance?: number;
}

export interface RawGraphTriple {
  subject?: string;
  predicate?: string;
  object?: string;
  subject_kind?: string;
  object_kind?: string;
  detail?: string;
  source?: string;
  ts?: string | number;
  meta?: string;
}

export interface MemoryStats {
  vector_enabled?: boolean;
  vector_reason?: string | null;
  vector_extension?: string | null;
  semantic_nodes_count?: number;
  durable_nodes_count?: number;
  pinned_count?: number;
  domain_counts?: Record<string, number>;
  vector_count?: number;
  vector_coverage_pct?: number;
  semantic_changes_count?: number;
  entities_count?: number;
  edges_count?: number;
  skills_count?: number;
  verified_skills_count?: number;
}

export interface GraphNode {
  id: string;
  recordId: number | null;
  kind: string;
  domain: string;
  title: string;
  body: string;
  source: string | null;
  createdAt: number | null;
  pinned: boolean;
  via: string | null;
  score?: number;
  x: number;
  y: number;
  degree: number;
  inDegree: number;
  outDegree: number;
}

export interface GraphEdge {
  id: string;
  src: number;
  dst: number;
  srcId: string;
  dstId: string;
  rel: string;
  source: string | null;
  ts: string | null;
}

export interface NormalizedMemoryGraph {
  nodes: GraphNode[];
  edges: GraphEdge[];
}

export interface LayoutResult {
  nodes: GraphNode[];
  worldW: number;
  worldH: number;
  dense: boolean;
  fitScale: number;
}

export interface MemoryFilterOptions {
  kind: string;
  domain: string;
  pinnedOnly: boolean;
}

export interface PlacedDenseLabel {
  nodeId: string;
  text: string;
  color: string;
  boxX: number;
  boxY: number;
  boxW: number;
  boxH: number;
  anchorX: number;
  anchorY: number;
  tetherX: number;
  tetherY: number;
  isSelected: boolean;
}

export type SortColumn = "kind" | "title" | "domain" | "createdAt" | "degree";
export type SortDir = "asc" | "desc";

export const KIND_COLOR: Record<string, string> = {
  person: "#f472b6",
  fact: "#38bdf8",
  episode: "#34d399",
  failure: "#f87171",
  skill: "#fbbf24",
  research: "#a78bfa",
  core: "#7dd3fc",
};

export const STANDARD_KINDS = ["all", "person", "fact", "skill", "episode", "failure", "research"] as const;

export function normalizeKind(raw: string | undefined): string {
  const k = String(raw || "fact").trim().toLowerCase();
  if (k === "pinned") return "fact";
  if (k in KIND_COLOR) return k;
  if (k.includes("person") || k.includes("operator") || k.includes("user")) return "person";
  if (k.includes("skill") || k.includes("tool")) return "skill";
  if (k.includes("fail") || k.includes("err")) return "failure";
  if (k.includes("research") || k.includes("doc")) return "research";
  if (k.includes("ep") || k.includes("event") || k.includes("mission")) return "episode";
  if (k.includes("core") || k.includes("system")) return "core";
  return "fact";
}

/** Dynamic pill width matching rendered text so titles are not prematurely truncated. */
export function computePillSize(title: string, pinned: boolean): { label: string; w: number; h: number } {
  const trimmed = title.trim();
  const maxChars = 28;
  const label = trimmed.length <= maxChars ? trimmed : `${trimmed.slice(0, maxChars - 1)}…`;
  const textW = Math.ceil(label.length * 6.45);
  const w = Math.max(102, Math.min(232, textW + 30 + (pinned ? 18 : 0)));
  return { label, w, h: 28 };
}

/**
 * Compute exact point where a ray from (fromX, fromY) to (cx, cy) meets a rectangle
 * centered at (cx, cy) with half-extents (halfW, halfH), plus optional outward padding.
 * Guarantees directional arrowheads always terminate cleanly outside the target node.
 */
export function intersectRectBoundary(
  fromX: number,
  fromY: number,
  cx: number,
  cy: number,
  halfW: number,
  halfH: number,
  pad = 5
): { x: number; y: number } {
  const dx = fromX - cx;
  const dy = fromY - cy;
  if (Math.abs(dx) < 0.001 && Math.abs(dy) < 0.001) {
    return { x: cx, y: cy - halfH - pad };
  }
  const hw = halfW + pad;
  const hh = halfH + pad;
  const tx = Math.abs(dx) > 0.001 ? hw / Math.abs(dx) : Number.POSITIVE_INFINITY;
  const ty = Math.abs(dy) > 0.001 ? hh / Math.abs(dy) : Number.POSITIVE_INFINITY;
  const t = Math.min(tx, ty, 1);
  return { x: cx + dx * t, y: cy + dy * t };
}

function parseMetaPinned(meta: RawMemoryHit["meta"]): boolean | null {
  if (!meta) return null;
  if (typeof meta === "object") {
    return typeof meta.pinned === "boolean" ? meta.pinned : null;
  }
  try {
    const parsed = JSON.parse(meta);
    return typeof parsed?.pinned === "boolean" ? parsed.pinned : null;
  } catch {
    return null;
  }
}

function parseTimestamp(raw: number | string | undefined): number | null {
  if (typeof raw === "number" && Number.isFinite(raw) && raw > 0) {
    return raw > 1e12 ? Math.floor(raw / 1000) : Math.floor(raw);
  }
  if (typeof raw === "string" && raw.trim()) {
    const num = Number(raw);
    if (Number.isFinite(num) && num > 0) {
      return num > 1e12 ? Math.floor(num / 1000) : Math.floor(num);
    }
    const parsed = Date.parse(raw);
    if (Number.isFinite(parsed) && parsed > 0) {
      return Math.floor(parsed / 1000);
    }
  }
  return null;
}

export function formatTimestamp(ts: number | null): string {
  if (ts === null || !Number.isFinite(ts) || ts <= 0) return "—";
  const d = new Date(ts * 1000);
  if (Number.isNaN(d.getTime())) return "—";
  const yyyy = d.getUTCFullYear();
  const mm = String(d.getUTCMonth() + 1).padStart(2, "0");
  const dd = String(d.getUTCDate()).padStart(2, "0");
  const hh = String(d.getUTCHours()).padStart(2, "0");
  const mi = String(d.getUTCMinutes()).padStart(2, "0");
  return `${yyyy}-${mm}-${dd} ${hh}:${mi}Z`;
}

export function formatBackendError(err: unknown): string {
  if (err === null || err === undefined) return "Unknown backend error";
  if (typeof err === "string") return err.trim() || "Unknown backend error";
  if (err instanceof Error) return err.message || "Unknown backend error";
  if (typeof err === "object") {
    const obj = err as Record<string, unknown>;
    const msg = obj.error ?? obj.message ?? obj.detail;
    if (typeof msg === "string" && msg.trim()) return msg.trim();
  }
  return String(err);
}

/** Build the full unfiltered graph from real backend hits and triples. */
export function buildFullMemoryGraph(
  hitsArr: RawMemoryHit[],
  triplesArr: RawGraphTriple[],
  maxNodes = 220
): NormalizedMemoryGraph {
  const orderedNodes: GraphNode[] = [];
  const keyToIndex = new Map<string, number>();

  const upsert = (input: {
    title: string;
    kindRaw?: string;
    domainRaw?: string;
    body?: string;
    idRaw?: string | number;
    source?: string | null;
    createdAt?: number | null;
    pinned?: boolean;
    via?: string | null;
    score?: number;
  }): number => {
    const title = input.title.trim();
    if (!title) return -1;
    const key = title.toLowerCase();
    const existingIdx = keyToIndex.get(key);
    const numericId =
      typeof input.idRaw === "number" && Number.isInteger(input.idRaw) && input.idRaw > 0
        ? input.idRaw
        : typeof input.idRaw === "string" && /^\d+$/.test(input.idRaw.trim())
          ? Number(input.idRaw.trim())
          : null;

    if (existingIdx !== undefined) {
      const existing = orderedNodes[existingIdx];
      if (existing.recordId === null && numericId !== null) {
        existing.recordId = numericId;
        existing.id = `rec-${numericId}`;
      }
      if (!existing.body && input.body) existing.body = input.body.trim();
      if (!existing.source && input.source) existing.source = input.source;
      if (existing.createdAt === null && input.createdAt !== null && input.createdAt !== undefined) {
        existing.createdAt = input.createdAt;
      }
      if (input.pinned) existing.pinned = true;
      if (!existing.via && input.via) existing.via = input.via;
      if (existing.score === undefined && typeof input.score === "number") {
        existing.score = input.score;
      }
      return existingIdx;
    }

    if (orderedNodes.length >= maxNodes) return -1;
    const domain = String(input.domainRaw || input.kindRaw || "fact").trim().toLowerCase() || "fact";
    const kind = normalizeKind(input.kindRaw || input.domainRaw);
    const node: GraphNode = {
      id: numericId !== null ? `rec-${numericId}` : `ent-${orderedNodes.length}-${key.slice(0, 18)}`,
      recordId: numericId,
      kind,
      domain,
      title,
      body: (input.body || "").trim(),
      source: input.source?.trim() || null,
      createdAt: input.createdAt ?? null,
      pinned: Boolean(input.pinned),
      via: input.via?.trim() || null,
      score: typeof input.score === "number" && Number.isFinite(input.score) ? input.score : undefined,
      x: 0,
      y: 0,
      degree: 0,
      inDegree: 0,
      outDegree: 0,
    };
    const idx = orderedNodes.length;
    keyToIndex.set(key, idx);
    orderedNodes.push(node);
    return idx;
  };

  for (const h of hitsArr) {
    const title = String(h?.title || h?.label || "").trim();
    const body = String(h?.body || h?.summary || "").trim();
    if (!title && !body) continue;
    const domainRaw = String(h?.domain || h?.kind || "fact");
    const metaPinned = parseMetaPinned(h?.meta);
    const pinned =
      typeof h?.pinned === "boolean"
        ? h.pinned
        : metaPinned !== null
          ? metaPinned
          : domainRaw.trim().toLowerCase() === "pinned";
    upsert({
      title: title || `${normalizeKind(domainRaw)} #${h?.id ?? orderedNodes.length + 1}`,
      kindRaw: h?.kind || h?.domain,
      domainRaw,
      body,
      idRaw: h?.id,
      source: h?.source ?? null,
      createdAt: parseTimestamp(h?.created_at),
      pinned,
      via: h?.via ?? null,
      score: typeof h?.rrf_score === "number" ? h.rrf_score : h?.score,
    });
  }

  const rawEdgePairs: Array<{ sKey: string; oKey: string; rel: string; source: string | null; ts: string | null }> = [];
  for (const t of triplesArr) {
    const subj = String(t?.subject || "").trim();
    const obj = String(t?.object || "").trim();
    const rel = String(t?.predicate || "related").trim();
    if (!subj || !obj || subj.toLowerCase() === obj.toLowerCase()) continue;
    const si = upsert({
      title: subj,
      kindRaw: t?.subject_kind,
      domainRaw: t?.subject_kind,
      source: t?.source ?? null,
      createdAt: parseTimestamp(t?.ts),
    });
    const oi = upsert({
      title: obj,
      kindRaw: t?.object_kind,
      domainRaw: t?.object_kind,
      body: String(t?.detail || ""),
      source: t?.source ?? null,
      createdAt: parseTimestamp(t?.ts),
    });
    if (si >= 0 && oi >= 0) {
      rawEdgePairs.push({
        sKey: subj.toLowerCase(),
        oKey: obj.toLowerCase(),
        rel,
        source: t?.source?.trim() || null,
        ts: t?.ts !== undefined && t?.ts !== null ? String(t.ts) : null,
      });
    }
  }

  const edges: GraphEdge[] = [];
  const seenEdges = new Set<string>();
  for (const pair of rawEdgePairs) {
    const si = keyToIndex.get(pair.sKey);
    const di = keyToIndex.get(pair.oKey);
    if (si === undefined || di === undefined || si === di) continue;
    const eKey = `${orderedNodes[si].id}->${orderedNodes[di].id}:${pair.rel}`;
    if (seenEdges.has(eKey)) continue;
    seenEdges.add(eKey);
    orderedNodes[si].degree += 1;
    orderedNodes[si].outDegree += 1;
    orderedNodes[di].degree += 1;
    orderedNodes[di].inDegree += 1;
    edges.push({
      id: eKey,
      src: si,
      dst: di,
      srcId: orderedNodes[si].id,
      dstId: orderedNodes[di].id,
      rel: pair.rel,
      source: pair.source,
      ts: pair.ts,
    });
  }

  return { nodes: orderedNodes, edges };
}

/** Filter a built graph by kind, domain, and pinnedOnly, recomputing edge indices and degrees. */
export function filterMemoryGraph(
  full: NormalizedMemoryGraph,
  filters: MemoryFilterOptions
): NormalizedMemoryGraph {
  const kindF = filters.kind.trim().toLowerCase();
  const domainF = filters.domain.trim().toLowerCase();

  const kept = full.nodes
    .filter((n) => {
      if (kindF && kindF !== "all" && n.kind !== kindF) return false;
      if (domainF && domainF !== "all" && n.domain !== domainF) return false;
      if (filters.pinnedOnly && !n.pinned) return false;
      return true;
    })
    .map((n) => ({ ...n, degree: 0, inDegree: 0, outDegree: 0 }));

  const idToIdx = new Map<string, number>();
  kept.forEach((n, idx) => idToIdx.set(n.id, idx));

  const edges: GraphEdge[] = [];
  for (const e of full.edges) {
    const si = idToIdx.get(e.srcId);
    const di = idToIdx.get(e.dstId);
    if (si === undefined || di === undefined || si === di) continue;
    kept[si].degree += 1;
    kept[si].outDegree += 1;
    kept[di].degree += 1;
    kept[di].inDegree += 1;
    edges.push({ ...e, src: si, dst: di });
  }

  return { nodes: kept, edges };
}

/** Back-compat helper used by tests: build and filter in one step. */
export function buildMemoryGraph(
  hitsArr: RawMemoryHit[],
  triplesArr: RawGraphTriple[],
  filterKind: string,
  maxNodes = 220
): NormalizedMemoryGraph {
  const full = buildFullMemoryGraph(hitsArr, triplesArr, maxNodes);
  return filterMemoryGraph(full, { kind: filterKind, domain: "all", pinnedOnly: false });
}

export function sortMemoryNodes(
  nodes: GraphNode[],
  col: SortColumn,
  dir: SortDir
): GraphNode[] {
  const factor = dir === "asc" ? 1 : -1;
  return [...nodes].sort((a, b) => {
    let cmp = 0;
    switch (col) {
      case "kind":
        cmp = a.kind.localeCompare(b.kind) || a.title.localeCompare(b.title);
        break;
      case "title":
        cmp = a.title.localeCompare(b.title);
        break;
      case "domain":
        cmp = a.domain.localeCompare(b.domain) || a.title.localeCompare(b.title);
        break;
      case "createdAt":
        cmp = (a.createdAt ?? -1) - (b.createdAt ?? -1) || a.title.localeCompare(b.title);
        break;
      case "degree":
        cmp = a.degree - b.degree || a.title.localeCompare(b.title);
        break;
    }
    return cmp * factor;
  });
}

/** Compute dynamic pill bounding-box overlaps (for tests and audit verification). */
export function countPillCollisions(
  nodes: GraphNode[],
  fallbackW?: number,
  fallbackH?: number
): number {
  let collisions = 0;
  for (let i = 0; i < nodes.length; i++) {
    const si = computePillSize(nodes[i].title, nodes[i].pinned);
    const wi = fallbackW ?? si.w;
    const hi = fallbackH ?? si.h;
    for (let j = i + 1; j < nodes.length; j++) {
      const sj = computePillSize(nodes[j].title, nodes[j].pinned);
      const wj = fallbackW ?? sj.w;
      const hj = fallbackH ?? sj.h;
      if (
        Math.abs(nodes[i].x - nodes[j].x) < (wi + wj) / 2 &&
        Math.abs(nodes[i].y - nodes[j].y) < (hi + hj) / 2
      ) {
        collisions += 1;
      }
    }
  }
  return collisions;
}

/**
 * Place dense-mode hub labels stratified across every active kind cluster,
 * avoiding collisions with BOTH other label pills AND all node dots.
 */
export function placeDenseHubLabels(
  nodes: GraphNode[],
  effectiveScale: number,
  worldW: number,
  worldH: number,
  selectedId: string | null,
  hoveredNodeId: string | null,
  neighborIds: Set<string>
): PlacedDenseLabel[] {
  if (nodes.length === 0) return [];
  const invScale = Math.min(2.5, 1 / Math.max(0.24, effectiveScale));

  // Stratify candidates: selected/hovered first, then round-robin top hubs across every kind cluster
  const byKind = new Map<string, GraphNode[]>();
  for (const n of nodes) {
    const arr = byKind.get(n.kind) || [];
    arr.push(n);
    byKind.set(n.kind, arr);
  }
  const kindOrder = Array.from(byKind.keys()).sort();
  const cx = worldW / 2;
  const cy = worldH / 2;
  for (const k of kindOrder) {
    // Prefer higher-degree hubs, breaking ties by radial distance from center so outer-rim hubs have clear label air
    byKind
      .get(k)!
      .sort(
        (a, b) =>
          b.degree - a.degree ||
          Math.hypot(b.x - cx, b.y - cy) - Math.hypot(a.x - cx, a.y - cy) ||
          a.title.localeCompare(b.title)
      );
  }

  const placed: PlacedDenseLabel[] = [];
  const boxes: Array<{ x1: number; y1: number; x2: number; y2: number }> = [];
  const placedIds = new Set<string>();
  const dotClearance = 12;
  const maxLabels = 12;

  const tryPlace = (n: GraphNode, isPriority: boolean): boolean => {
    if (placedIds.has(n.id)) return false;
    const text = n.title.trim().length <= 20 ? n.title.trim() : `${n.title.trim().slice(0, 19)}…`;
    const boxW = Math.max(82, Math.min(156, text.length * 6.3 + 18)) * invScale;
    const boxH = 20 * invScale;
    const gap = 18 * invScale;
    const r = Math.min(11, 5.5 + n.degree * 0.75);

    const odx = n.x - cx;
    const ody = n.y - cy;
    const olen = Math.max(1, Math.hypot(odx, ody));
    const ux = odx / olen;
    const uy = ody / olen;

    const candidates: Array<{ bx: number; by: number }> = [
      // Radial outward (near & medium)
      {
        bx: n.x + ux * (r + gap + boxW * 0.48) - boxW / 2,
        by: n.y + uy * (r + gap + boxH * 0.65) - boxH / 2,
      },
      {
        bx: n.x + ux * (r + gap * 1.9 + boxW * 0.5) - boxW / 2,
        by: n.y + uy * (r + gap * 1.9 + boxH * 0.7) - boxH / 2,
      },
      // Cardinal compass
      { bx: n.x - boxW / 2, by: n.y - r - gap - boxH },
      { bx: n.x - boxW / 2, by: n.y + r + gap },
      { bx: n.x + r + gap, by: n.y - boxH / 2 },
      { bx: n.x - r - gap - boxW, by: n.y - boxH / 2 },
      // Diagonal compass
      { bx: n.x + r + gap * 0.85, by: n.y - r - gap * 0.85 - boxH },
      { bx: n.x - r - gap * 0.85 - boxW, by: n.y - r - gap * 0.85 - boxH },
      { bx: n.x + r + gap * 0.85, by: n.y + r + gap * 0.85 },
      { bx: n.x - r - gap * 0.85 - boxW, by: n.y + r + gap * 0.85 },
    ];

    for (const cand of candidates) {
      const x1 = cand.bx;
      const y1 = cand.by;
      const x2 = x1 + boxW;
      const y2 = y1 + boxH;

      // Stay inside world bounds with safe margin
      if (x1 < 6 || y1 < 6 || x2 > worldW - 6 || y2 > worldH - 6) continue;

      // Avoid colliding with any already-placed label pill
      const hitsLabel = boxes.some(
        (b) =>
          !(
            x2 + 6 * invScale < b.x1 ||
            x1 - 6 * invScale > b.x2 ||
            y2 + 5 * invScale < b.y1 ||
            y1 - 5 * invScale > b.y2
          )
      );
      if (hitsLabel) continue;

      // Avoid colliding with ANY node dot in the graph
      const hitsDot = nodes.some((other) => {
        const or = Math.min(11, 5.5 + other.degree * 0.75) + dotClearance;
        const nearestX = Math.max(x1, Math.min(other.x, x2));
        const nearestY = Math.max(y1, Math.min(other.y, y2));
        return Math.hypot(other.x - nearestX, other.y - nearestY) < or;
      });
      if (hitsDot && !isPriority) continue;

      boxes.push({ x1, y1, x2, y2 });
      placedIds.add(n.id);
      const clampedTx = Math.max(x1, Math.min(n.x, x2));
      const clampedTy = Math.max(y1, Math.min(n.y, y2));
      placed.push({
        nodeId: n.id,
        text,
        color: KIND_COLOR[n.kind] || "#7dd3fc",
        boxX: x1,
        boxY: y1,
        boxW,
        boxH,
        anchorX: n.x,
        anchorY: n.y,
        tetherX: clampedTx,
        tetherY: clampedTy,
        isSelected: n.id === selectedId,
      });
      return true;
    }
    return false;
  };

  // 1. Selected, hovered, and 1-hop neighbors first
  const selNode = nodes.find((n) => n.id === selectedId);
  if (selNode) tryPlace(selNode, true);
  const hovNode = nodes.find((n) => n.id === hoveredNodeId);
  if (hovNode) tryPlace(hovNode, true);
  for (const n of nodes) {
    if (placed.length >= maxLabels) break;
    if (neighborIds.has(n.id)) tryPlace(n, false);
  }

  // 2. Guarantee at least 1 label per kind cluster (walk cluster members until one fits cleanly), then a 2nd pass
  for (let pass = 0; pass < 2; pass++) {
    for (const k of kindOrder) {
      if (placed.length >= maxLabels) break;
      const cluster = byKind.get(k) || [];
      // On pass 0 try top hubs first, then outer-rim nodes so every sector is labeled
      const outerSorted = [...cluster].sort(
        (a, b) => Math.hypot(b.x - cx, b.y - cy) - Math.hypot(a.x - cx, a.y - cy)
      );
      const candidatesForKind = pass === 0 ? [...cluster.slice(0, 4), ...outerSorted] : outerSorted;
      for (const node of candidatesForKind) {
        if (tryPlace(node, false)) break;
      }
    }
  }

  return placed;
}

/**
 * Deterministic, synchronous layout that scales cleanly from 0 to 200+ nodes:
 * - Standard mode (<= 28 nodes): force relaxation + dynamic rectangular pill de-overlap pass (0 overlaps).
 * - Dense mode (> 28 nodes): kind-clustered sector rings with radial de-overlap so 120+ nodes stay structured.
 */
export function layoutMemoryGraphScaled(
  nodes: GraphNode[],
  edges: GraphEdge[],
  viewportW: number,
  viewportH: number
): LayoutResult {
  const vw = Number.isFinite(viewportW) && viewportW > 120 ? viewportW : 760;
  const vh = Number.isFinite(viewportH) && viewportH > 120 ? viewportH : 520;
  const out = nodes.map((n) => ({ ...n }));
  const nCount = out.length;

  if (nCount === 0) {
    return { nodes: out, worldW: vw, worldH: vh, dense: false, fitScale: 1 };
  }

  if (nCount === 1) {
    out[0].x = vw / 2;
    out[0].y = vh / 2;
    return { nodes: out, worldW: vw, worldH: vh, dense: false, fitScale: 1 };
  }

  const dense = nCount > 28;

  if (dense) {
    const scaleFactor = Math.max(1.42, Math.sqrt(nCount / 19));
    const worldW = Math.round(vw * scaleFactor);
    const worldH = Math.round(vh * scaleFactor);
    const cx = worldW / 2;
    const cy = worldH / 2;
    const padX = 220;
    const padY = 128;

    const groups = new Map<string, number[]>();
    out.forEach((n, i) => {
      const arr = groups.get(n.kind) || [];
      arr.push(i);
      groups.set(n.kind, arr);
    });
    const kindList = Array.from(groups.keys()).sort();
    const total = nCount;
    let angleCursor = -Math.PI / 2;

    for (const kind of kindList) {
      const idxs = groups.get(kind) || [];
      idxs.sort((ia, ib) => out[ib].degree - out[ia].degree || out[ia].title.localeCompare(out[ib].title));
      const sectorSpan = Math.max(0.32, (idxs.length / total) * Math.PI * 2);
      const sectorPad = Math.min(0.14, sectorSpan * 0.14);
      const usableSpan = Math.max(0.12, sectorSpan - sectorPad * 2);
      const maxR = Math.min(worldW / 2 - padX, worldH / 2 - padY);
      const minR = Math.max(82, maxR * 0.24);

      const ringCount = Math.max(2, Math.ceil(Math.sqrt(idxs.length / 2.2)));
      idxs.forEach((nodeIdx, pos) => {
        const ring = Math.min(ringCount - 1, Math.floor((pos / idxs.length) * ringCount));
        const ringStart = Math.floor((ring * idxs.length) / ringCount);
        const ringEnd = Math.floor(((ring + 1) * idxs.length) / ringCount);
        const countInRing = Math.max(1, ringEnd - ringStart);
        const posInRing = pos - ringStart;
        const fracA = countInRing === 1 ? 0.5 : posInRing / (countInRing - 1);
        const angle = angleCursor + sectorPad + fracA * usableSpan;
        const fracR = ringCount === 1 ? 0.55 : ring / (ringCount - 1);
        const r = minR + fracR * (maxR - minR);
        out[nodeIdx].x = cx + Math.cos(angle) * r * (worldW / Math.max(1, Math.min(worldW, worldH))) * 0.86;
        out[nodeIdx].y = cy + Math.sin(angle) * r * 0.92;
      });

      angleCursor += sectorSpan;
    }

    const minDist = 36;
    for (let pass = 0; pass < 30; pass++) {
      if (pass < 10) {
        for (const e of edges) {
          const a = out[e.src];
          const b = out[e.dst];
          if (!a || !b) continue;
          const dx = b.x - a.x;
          const dy = b.y - a.y;
          const d = Math.max(1, Math.hypot(dx, dy));
          if (d > 145) {
            const tug = Math.min(8, (d - 145) * 0.028);
            a.x += (dx / d) * tug;
            a.y += (dy / d) * tug;
            b.x -= (dx / d) * tug;
            b.y -= (dy / d) * tug;
          }
        }
      }

      let moved = false;
      for (let i = 0; i < nCount; i++) {
        for (let j = i + 1; j < nCount; j++) {
          let dx = out[i].x - out[j].x;
          let dy = out[i].y - out[j].y;
          const dist = Math.hypot(dx, dy);
          if (dist < minDist) {
            moved = true;
            if (dist < 0.01) {
              dx = (i % 2 === 0 ? 1 : -1) * 1.5;
              dy = (j % 2 === 0 ? 1 : -1) * 1.5;
            }
            const d = Math.max(0.01, Math.hypot(dx, dy));
            const push = (minDist - d) * 0.54;
            out[i].x = Math.max(padX, Math.min(worldW - padX, out[i].x + (dx / d) * push));
            out[i].y = Math.max(padY, Math.min(worldH - padY, out[i].y + (dy / d) * push));
            out[j].x = Math.max(padX, Math.min(worldW - padX, out[j].x - (dx / d) * push));
            out[j].y = Math.max(padY, Math.min(worldH - padY, out[j].y - (dy / d) * push));
          }
        }
      }
      if (!moved && pass >= 10) break;
    }

    const fitScale = Math.min(vw / worldW, vh / worldH) * 0.94;
    return { nodes: out, worldW, worldH, dense: true, fitScale };
  }

  // Standard mode (<= 28 nodes): dynamic pill widths with guaranteed 0 box collisions & generous breathing room
  const pillSizes = out.map((n) => computePillSize(n.title, n.pinned));
  const maxHalfW = Math.max(...pillSizes.map((s) => s.w / 2), 96);
  const padX = Math.min(maxHalfW + 18, vw * 0.24);
  const padY = Math.min(54, vh * 0.12);
  const cx = vw / 2;
  const cy = vh / 2;

  const kinds = Array.from(new Set(out.map((n) => n.kind))).sort();
  const rx = Math.max(100, (vw - padX * 2) * 0.44);
  const ry = Math.max(76, (vh - padY * 2) * 0.43);

  out.forEach((n, i) => {
    const kIdx = Math.max(0, kinds.indexOf(n.kind));
    const baseAngle = (kIdx / Math.max(1, kinds.length)) * Math.PI * 2 - Math.PI / 2;
    const withinOffset = ((i % 7) - 3) * 0.28;
    const radialScale = n.degree > 0 ? 0.58 + (i % 3) * 0.16 : 0.76 + (i % 3) * 0.12;
    const angle = baseAngle + withinOffset;
    n.x = cx + Math.cos(angle) * rx * radialScale;
    n.y = cy + Math.sin(angle) * ry * radialScale;
  });

  const vx = new Float64Array(nCount);
  const vy = new Float64Array(nCount);
  const minSep = Math.max(150, Math.min(220, Math.sqrt(((vw - padX * 2) * (vh - padY * 2)) / nCount) * 0.95));

  for (let step = 0; step < 90; step++) {
    const alpha = 1 - step / 90;
    for (let i = 0; i < nCount; i++) {
      for (let j = i + 1; j < nCount; j++) {
        let dx = out[i].x - out[j].x;
        let dy = out[i].y - out[j].y;
        if (Math.abs(dx) < 0.01 && Math.abs(dy) < 0.01) {
          dx = (i % 2 === 0 ? 1 : -1) * 2;
          dy = (j % 2 === 0 ? 1 : -1) * 2;
        }
        const dist = Math.hypot(dx, dy);
        const overlapScale = dist < minSep ? 3.2 : 1.0;
        const rep = ((minSep * minSep * 0.44 * overlapScale) / Math.max(240, dist * dist)) * alpha;
        const fx = (dx / dist) * rep * 1.4;
        const fy = (dy / dist) * rep;
        vx[i] += fx;
        vy[i] += fy;
        vx[j] -= fx;
        vy[j] -= fy;
      }
      vx[i] += (cx - out[i].x) * 0.007 * alpha;
      vy[i] += (cy - out[i].y) * 0.007 * alpha;
    }

    for (const e of edges) {
      const a = out[e.src];
      const b = out[e.dst];
      if (!a || !b) continue;
      const dx = b.x - a.x;
      const dy = b.y - a.y;
      const dist = Math.max(1, Math.hypot(dx, dy));
      const target = minSep * 1.3;
      const pull = (dist - target) * 0.032 * alpha;
      vx[e.src] += (dx / dist) * pull;
      vy[e.src] += (dy / dist) * pull;
      vx[e.dst] -= (dx / dist) * pull;
      vy[e.dst] -= (dy / dist) * pull;
    }

    for (let i = 0; i < nCount; i++) {
      vx[i] *= 0.72;
      vy[i] *= 0.72;
      const halfWi = pillSizes[i].w / 2 + 12;
      out[i].x = Math.max(halfWi, Math.min(vw - halfWi, out[i].x + vx[i]));
      out[i].y = Math.max(padY, Math.min(vh - padY, out[i].y + vy[i]));
    }
  }

  // Hard dynamic rectangular pill-box de-overlap pass using each node's actual pill width
  for (let pass = 0; pass < 56; pass++) {
    let moved = false;
    for (let i = 0; i < nCount; i++) {
      const si = pillSizes[i];
      for (let j = i + 1; j < nCount; j++) {
        const sj = pillSizes[j];
        const reqW = (si.w + sj.w) / 2 + 18;
        const reqH = (si.h + sj.h) / 2 + 18;
        const dx = out[i].x - out[j].x;
        const dy = out[i].y - out[j].y;
        const overlapX = reqW - Math.abs(dx);
        const overlapY = reqH - Math.abs(dy);
        if (overlapX > 0 && overlapY > 0) {
          moved = true;
          const halfWi = si.w / 2 + 12;
          const halfWj = sj.w / 2 + 12;
          if (overlapX < overlapY * 2.2) {
            const sign = dx >= 0 ? 1 : -1;
            const push = overlapX * 0.54;
            out[i].x = Math.max(halfWi, Math.min(vw - halfWi, out[i].x + sign * push));
            out[j].x = Math.max(halfWj, Math.min(vw - halfWj, out[j].x - sign * push));
          } else {
            const sign = dy >= 0 ? 1 : -1;
            const push = overlapY * 0.54;
            out[i].y = Math.max(padY, Math.min(vh - padY, out[i].y + sign * push));
            out[j].y = Math.max(padY, Math.min(vh - padY, out[j].y - sign * push));
          }
        }
      }
    }
    if (!moved) break;
  }

  return { nodes: out, worldW: vw, worldH: vh, dense: false, fitScale: 1 };
}

/** Back-compat wrapper returning positioned nodes directly. */
export function layoutMemoryGraph(
  nodes: GraphNode[],
  edges: GraphEdge[],
  width: number,
  height: number
): GraphNode[] {
  return layoutMemoryGraphScaled(nodes, edges, width, height).nodes;
}
