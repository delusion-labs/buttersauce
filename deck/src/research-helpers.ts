export type ResearchSourceStatus = "fetched" | "unverified" | "verified" | "failed";
export type ResearchStatusFilter = "all" | "fetched" | "unverified" | "failed";
export type ResearchSortCol = "index" | "title" | "domain" | "status" | "time";
export type SortDir = "asc" | "desc";

export interface ResearchPrivacyConfig {
  localOnly: boolean;
  mode: "local_only" | "network_allowed";
  configuredProviders: string[];
}

export interface ResearchSource {
  id: string;
  index: number;
  title: string;
  url: string;
  safeUrl: string | null;
  domain: string;
  snippet: string;
  provider: string;
  httpStatus: number | null;
  status: ResearchSourceStatus;
  claimVerified: boolean;
  score: number | null;
  retrievedAt: string;
  error: string | null;
  raw: unknown;
}

export interface ResearchSession {
  id: string;
  memoryId: number | null;
  query: string;
  brief: string;
  provider: string;
  retrievedAt: string;
  elapsedMs: number | null;
  claimVerified: boolean;
  savedToMemory: boolean;
  sources: ResearchSource[];
  raw: unknown;
}

export interface ResearchKpis {
  sessionCount: number;
  totalSources: number;
  visibleSources: number;
  fetchedCount: number;
  unverifiedCount: number;
  verifiedCount: number;
  failedCount: number;
  elapsedMs: number | null;
  latestAge: string;
  stale: boolean;
}

export interface FormattedTimestamp {
  short: string;
  full: string;
  age: string;
  stale: boolean;
  epochMs: number;
}

export type BriefSegment =
  | { kind: "text"; value: string }
  | { kind: "citation"; index: number };

const STALE_MS = 24 * 60 * 60 * 1000;

/** Strictly validate external URLs: permit ONLY http:// and https:// with non-empty safe host. */
export function sanitizeHttpUrl(raw: string | null | undefined): string | null {
  if (!raw || typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (/[\s\u0000-\u001f\u007f]/.test(trimmed)) return null;
  try {
    const u = new URL(trimmed);
    if (u.protocol !== "http:" && u.protocol !== "https:") return null;
    if (!u.hostname || u.username || u.password) return null;
    return u.href;
  } catch {
    return null;
  }
}

export function extractDomain(rawUrl: string | null | undefined): string {
  const safe = sanitizeHttpUrl(rawUrl);
  if (!safe) return "—";
  try {
    const host = new URL(safe).hostname.toLowerCase();
    return host.startsWith("www.") ? host.slice(4) : host;
  } catch {
    return "—";
  }
}

const PROVIDER_LABELS: Record<string, string> = {
  openrouter_perplexity_sonar: "Perplexity Sonar",
  duckduckgo_instant: "DuckDuckGo",
  duckduckgo_html: "DuckDuckGo",
  wikipedia_search: "Wikipedia",
  local_only_blocked: "Local Only",
  memory: "Saved Memory",
  saved_memory: "Saved Memory",
  pane_action: "Saved Memory",
  hud_research: "Research",
  fts5: "Local Memory",
  "fts5+sqlite-vec": "Hybrid Memory",
};

export function formatResearchProvider(raw: string | null | undefined): string {
  if (!raw || typeof raw !== "string") return "—";
  const trimmed = raw.trim();
  if (!trimmed) return "—";
  const lower = trimmed.toLowerCase();
  if (PROVIDER_LABELS[lower]) return PROVIDER_LABELS[lower];
  if (lower.startsWith("gemini_google_search")) {
    const model = trimmed.split(":")[1]?.trim();
    if (!model) return "Gemini Search";
    return `Gemini (${model.replace(/^gemini-/, "").replace(/-/g, " ")})`;
  }
  return trimmed
    .replace(/[_-]+/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .split(" ")
    .map((w) => (w ? w[0].toUpperCase() + w.slice(1) : ""))
    .join(" ");
}

export function formatSourceStatusLabel(source: Pick<ResearchSource, "status" | "httpStatus" | "claimVerified">): string {
  if (source.status === "failed") {
    return source.httpStatus != null && source.httpStatus > 0
      ? `Failed · ${source.httpStatus}`
      : "Failed";
  }
  if (source.claimVerified && source.status === "verified") {
    return "Verified";
  }
  if (source.status === "fetched" && source.httpStatus != null && source.httpStatus >= 200 && source.httpStatus < 300) {
    return "Fetched";
  }
  return "Unverified";
}

export function formatSourceStatusTone(
  source: Pick<ResearchSource, "status" | "claimVerified">
): "ok" | "info" | "warn" | "err" {
  if (source.status === "failed") return "err";
  if (source.claimVerified && source.status === "verified") return "ok";
  if (source.status === "fetched") return "info";
  return "warn";
}

export function formatElapsedMs(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms) || ms < 0) return "—";
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(2)} s`;
}

export function formatResearchTimestamp(
  raw: string | number | null | undefined,
  nowMs: number = Date.now()
): FormattedTimestamp {
  if (raw == null || raw === "") {
    return { short: "—", full: "—", age: "—", stale: false, epochMs: 0 };
  }
  let ms = 0;
  if (typeof raw === "number" && Number.isFinite(raw)) {
    ms = raw < 1e12 ? raw * 1000 : raw;
  } else if (typeof raw === "string") {
    const num = Number(raw);
    if (Number.isFinite(num) && raw.trim() !== "") {
      ms = num < 1e12 ? num * 1000 : num;
    } else {
      const parsed = Date.parse(raw);
      ms = Number.isFinite(parsed) ? parsed : 0;
    }
  }
  if (!ms) {
    return { short: "—", full: "—", age: "—", stale: false, epochMs: 0 };
  }
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  const short = `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(
    d.getHours()
  )}:${pad(d.getMinutes())}`;
  const full = `${short}:${pad(d.getSeconds())}`;
  const diffMs = Math.max(0, nowMs - ms);
  const diffSec = Math.floor(diffMs / 1000);
  let age: string;
  if (diffSec < 60) age = `${diffSec}s ago`;
  else if (diffSec < 3600) age = `${Math.floor(diffSec / 60)}m ago`;
  else if (diffSec < 86400) age = `${Math.floor(diffSec / 3600)}h ago`;
  else age = `${Math.floor(diffSec / 86400)}d ago`;
  return {
    short,
    full,
    age,
    stale: diffMs > STALE_MS,
    epochMs: ms,
  };
}

function normalizeSourceItem(
  rawItem: unknown,
  index: number,
  defaultProvider: string,
  defaultRetrievedAt: string
): ResearchSource | null {
  if (!rawItem || typeof rawItem !== "object") return null;
  const obj = rawItem as Record<string, unknown>;
  const rawUrl = typeof obj.url === "string" ? obj.url.trim() : typeof obj.uri === "string" ? obj.uri.trim() : "";
  const safeUrl = sanitizeHttpUrl(rawUrl);
  const domain = extractDomain(rawUrl);
  const rawTitle = typeof obj.title === "string" ? obj.title.trim() : "";
  const title = rawTitle || (domain !== "—" ? domain : `Source ${index}`);
  const snippet =
    typeof obj.snippet === "string"
      ? obj.snippet.trim()
      : typeof obj.excerpt === "string"
        ? obj.excerpt.trim()
        : typeof obj.preview === "string"
          ? obj.preview.trim()
          : "";
  const provider =
    typeof obj.provider === "string" && obj.provider.trim()
      ? obj.provider.trim()
      : typeof obj.source === "string" && obj.source.trim()
        ? obj.source.trim()
        : defaultProvider;
  const httpStatus =
    typeof obj.http_status === "number" && Number.isFinite(obj.http_status)
      ? obj.http_status
      : typeof obj.status_code === "number" && Number.isFinite(obj.status_code)
        ? obj.status_code
        : typeof obj.status === "number" && Number.isFinite(obj.status)
          ? obj.status
          : null;
  const error =
    typeof obj.error === "string" && obj.error.trim() ? obj.error.trim() : null;
  const explicitStatus = typeof obj.status === "string" ? obj.status.trim().toLowerCase() : "";
  const claimVerified = obj.claim_verified === true || obj.verified === true;
  let status: ResearchSourceStatus;
  if (error || explicitStatus === "failed" || explicitStatus === "error" || (httpStatus != null && httpStatus >= 400)) {
    status = "failed";
  } else if (claimVerified) {
    status = "verified";
  } else if (
    explicitStatus === "fetched" ||
    explicitStatus === "ok" ||
    (httpStatus != null && httpStatus >= 200 && httpStatus < 300)
  ) {
    status = "fetched";
  } else {
    status = "unverified";
  }
  const score =
    typeof obj.score === "number" && Number.isFinite(obj.score)
      ? obj.score
      : typeof obj.relevance === "number" && Number.isFinite(obj.relevance)
        ? obj.relevance
        : null;
  const retrievedAt =
    typeof obj.retrieved_at === "string" && obj.retrieved_at.trim()
      ? obj.retrieved_at.trim()
      : defaultRetrievedAt;

  return {
    id: typeof obj.id === "string" && obj.id.trim() ? obj.id.trim() : `src-${index}-${domain}`,
    index,
    title,
    url: rawUrl,
    safeUrl,
    domain,
    snippet,
    provider,
    httpStatus,
    status,
    claimVerified,
    score,
    retrievedAt,
    error,
    raw: rawItem,
  };
}

function parseMetaObject(rawMeta: unknown): Record<string, unknown> {
  if (!rawMeta) return {};
  if (typeof rawMeta === "object" && !Array.isArray(rawMeta)) {
    return rawMeta as Record<string, unknown>;
  }
  if (typeof rawMeta === "string") {
    try {
      const parsed = JSON.parse(rawMeta);
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        return parsed as Record<string, unknown>;
      }
    } catch {
      return {};
    }
  }
  return {};
}

export function parseMemoryResearchSessions(hits: unknown): ResearchSession[] {
  if (!Array.isArray(hits)) return [];
  const sessions: ResearchSession[] = [];
  for (const h of hits) {
    if (!h || typeof h !== "object") continue;
    const obj = h as Record<string, unknown>;
    const kind = String(obj.kind ?? obj.domain ?? "").toLowerCase();
    const meta = parseMetaObject(obj.meta ?? obj.metadata);
    const hasResearchSources = Array.isArray(meta.sources) || Array.isArray(meta.links);
    if (kind !== "research" && !hasResearchSources) continue;

    const idNum = typeof obj.id === "number" && Number.isFinite(obj.id) ? obj.id : null;
    const query = String(obj.title ?? "").trim() || "Untitled Research";
    const brief = String(obj.body ?? obj.content ?? "").trim();
    const provider =
      typeof meta.provider === "string" && meta.provider.trim()
        ? meta.provider.trim()
        : typeof obj.source === "string" && obj.source.trim()
          ? obj.source.trim()
          : "saved_memory";
    const retrievedAt =
      typeof meta.retrieved_at === "string" && meta.retrieved_at.trim()
        ? meta.retrieved_at.trim()
        : typeof obj.created_at === "string"
          ? obj.created_at
          : typeof obj.created_at === "number"
            ? new Date(obj.created_at < 1e12 ? obj.created_at * 1000 : obj.created_at).toISOString()
            : "";
    const elapsedMs =
      typeof meta.elapsed_ms === "number" && Number.isFinite(meta.elapsed_ms)
        ? meta.elapsed_ms
        : null;
    const claimVerified = meta.claim_verified === true;
    const rawLinks = Array.isArray(meta.sources)
      ? meta.sources
      : Array.isArray(meta.links)
        ? meta.links
        : [];
    const sources: ResearchSource[] = [];
    for (const item of rawLinks) {
      const s = normalizeSourceItem(item, sources.length + 1, provider, retrievedAt);
      if (s) sources.push(s);
    }

    sessions.push({
      id: idNum != null ? `mem-${idNum}` : `mem-${sessions.length + 1}`,
      memoryId: idNum,
      query,
      brief,
      provider,
      retrievedAt,
      elapsedMs,
      claimVerified,
      savedToMemory: true,
      sources,
      raw: h,
    });
  }
  return sessions.sort(
    (a, b) =>
      formatResearchTimestamp(b.retrievedAt).epochMs -
      formatResearchTimestamp(a.retrievedAt).epochMs
  );
}

export function parseLiveResearchResponse(
  query: string,
  payload: unknown,
  fallbackElapsedMs?: number | null
): ResearchSession {
  const obj = (payload && typeof payload === "object" ? payload : {}) as Record<string, unknown>;
  const title =
    typeof obj.title === "string" && obj.title.trim() ? obj.title.trim() : query.trim();
  const brief =
    typeof obj.text === "string" && obj.text.trim()
      ? obj.text.trim()
      : typeof obj.answer === "string" && obj.answer.trim()
        ? obj.answer.trim()
        : typeof obj.summary === "string" && obj.summary.trim()
          ? obj.summary.trim()
          : typeof obj.spoken === "string" && obj.spoken.trim()
            ? obj.spoken.trim()
            : "";
  const provider =
    typeof obj.source === "string" && obj.source.trim()
      ? obj.source.trim()
      : typeof obj.provider === "string" && obj.provider.trim()
        ? obj.provider.trim()
        : "research";
  const retrievedAt =
    typeof obj.retrieved_at === "string" && obj.retrieved_at.trim()
      ? obj.retrieved_at.trim()
      : new Date().toISOString();
  const elapsedMs =
    typeof obj.elapsed_ms === "number" && Number.isFinite(obj.elapsed_ms)
      ? obj.elapsed_ms
      : fallbackElapsedMs ?? null;
  const claimVerified = obj.claim_verified === true;
  const rawLinks = Array.isArray(obj.sources)
    ? obj.sources
    : Array.isArray(obj.links)
      ? obj.links
      : [];
  const sources: ResearchSource[] = [];
  for (const item of rawLinks) {
    const s = normalizeSourceItem(item, sources.length + 1, provider, retrievedAt);
    if (s) sources.push(s);
  }
  return {
    id: `live-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
    memoryId: typeof obj.memory_id === "number" ? obj.memory_id : null,
    query: title,
    brief,
    provider,
    retrievedAt,
    elapsedMs,
    claimVerified,
    savedToMemory: obj.saved_to_memory === true,
    sources,
    raw: payload,
  };
}

/** Parse inline [1], [2] markers strictly within 1..=sourceCount so dead citations never render as clickable pills. */
export function tokenizeBriefCitations(text: string, sourceCount: number): BriefSegment[] {
  if (!text) return [];
  if (sourceCount <= 0) return [{ kind: "text", value: text }];
  const re = /\[(\d{1,3})\]/g;
  const out: BriefSegment[] = [];
  let lastIdx = 0;
  let match: RegExpExecArray | null;
  while ((match = re.exec(text)) !== null) {
    const idx = Number(match[1]);
    if (idx >= 1 && idx <= sourceCount) {
      if (match.index > lastIdx) {
        out.push({ kind: "text", value: text.slice(lastIdx, match.index) });
      }
      out.push({ kind: "citation", index: idx });
      lastIdx = re.lastIndex;
    }
  }
  if (lastIdx < text.length) {
    out.push({ kind: "text", value: text.slice(lastIdx) });
  }
  return out;
}

export function filterAndSortSources(
  sources: ResearchSource[],
  filterQuery: string,
  statusFilter: ResearchStatusFilter,
  domainFilter: string,
  sortCol: ResearchSortCol,
  sortDir: SortDir
): ResearchSource[] {
  const q = filterQuery.trim().toLowerCase();
  const filtered = sources.filter((s) => {
    if (statusFilter === "fetched" && s.status !== "fetched" && s.status !== "verified") {
      return false;
    }
    if (statusFilter === "unverified" && s.status !== "unverified") {
      return false;
    }
    if (statusFilter === "failed" && s.status !== "failed") {
      return false;
    }
    if (domainFilter !== "all" && s.domain !== domainFilter) {
      return false;
    }
    if (!q) return true;
    return (
      s.title.toLowerCase().includes(q) ||
      s.domain.toLowerCase().includes(q) ||
      s.url.toLowerCase().includes(q) ||
      s.snippet.toLowerCase().includes(q) ||
      formatResearchProvider(s.provider).toLowerCase().includes(q)
    );
  });

  const dir = sortDir === "asc" ? 1 : -1;
  return [...filtered].sort((a, b) => {
    let cmp = 0;
    if (sortCol === "index") cmp = a.index - b.index;
    else if (sortCol === "title") cmp = a.title.localeCompare(b.title);
    else if (sortCol === "domain") cmp = a.domain.localeCompare(b.domain);
    else if (sortCol === "status") {
      cmp = formatSourceStatusLabel(a).localeCompare(formatSourceStatusLabel(b));
    } else if (sortCol === "time") {
      cmp =
        formatResearchTimestamp(a.retrievedAt).epochMs -
        formatResearchTimestamp(b.retrievedAt).epochMs;
    }
    return cmp !== 0 ? cmp * dir : a.index - b.index;
  });
}

export function computeResearchKpis(
  sessions: ResearchSession[],
  activeSession: ResearchSession | null,
  visibleSources: ResearchSource[],
  nowMs: number = Date.now()
): ResearchKpis {
  const allSources = activeSession?.sources ?? [];
  let fetchedCount = 0;
  let unverifiedCount = 0;
  let verifiedCount = 0;
  let failedCount = 0;
  for (const s of allSources) {
    if (s.status === "failed") failedCount += 1;
    else if (s.status === "verified" && s.claimVerified) verifiedCount += 1;
    else if (s.status === "fetched") fetchedCount += 1;
    else unverifiedCount += 1;
  }
  const tm = activeSession ? formatResearchTimestamp(activeSession.retrievedAt, nowMs) : null;
  return {
    sessionCount: sessions.length,
    totalSources: allSources.length,
    visibleSources: visibleSources.length,
    fetchedCount: fetchedCount + verifiedCount,
    unverifiedCount,
    verifiedCount,
    failedCount,
    elapsedMs: activeSession?.elapsedMs ?? null,
    latestAge: tm?.age ?? "—",
    stale: tm?.stale ?? false,
  };
}

/** Build a mathematically reconciled Sources KPI subtitle whose buckets always sum to totalSources. */
export function formatSourcesBreakdown(kpis: ResearchKpis): string {
  if (kpis.totalSources === 0) return "No cited sources";
  const parts: string[] = [];
  const fetchedOnly = Math.max(0, kpis.fetchedCount - kpis.verifiedCount);
  if (kpis.verifiedCount > 0) parts.push(`${kpis.verifiedCount} verified`);
  if (fetchedOnly > 0) parts.push(`${fetchedOnly} fetched`);
  if (kpis.unverifiedCount > 0) parts.push(`${kpis.unverifiedCount} unverified`);
  if (kpis.failedCount > 0) parts.push(`${kpis.failedCount} failed`);
  return parts.join(" · ") || `${kpis.totalSources} total`;
}

/** Clean word-boundary session label truncation for native GTK <select> options (no mid-word chop). */
export function formatSessionOptionLabel(query: string, sourceCount: number, maxChars: number): string {
  const clean = query.trim();
  const suffix = ` (${sourceCount})`;
  if (clean.length <= maxChars) return `${clean}${suffix}`;
  const budget = Math.max(8, maxChars - 1);
  const cut = clean.slice(0, budget);
  const lastSpace = cut.lastIndexOf(" ");
  const trimmed = lastSpace >= Math.floor(budget * 0.55) ? cut.slice(0, lastSpace) : cut;
  return `${trimmed.trimEnd()}…${suffix}`;
}

export function formatCitationText(source: ResearchSource): string {
  const tm = formatResearchTimestamp(source.retrievedAt);
  const urlPart = source.safeUrl ?? (source.url || "URL unavailable");
  const datePart = tm.short !== "—" ? ` (retrieved ${tm.short})` : "";
  return `[${source.index}] ${source.title} — ${urlPart}${datePart}`;
}

export function formatBriefMarkdown(session: ResearchSession): string {
  const lines: string[] = [
    `# ${session.query}`,
    "",
    `Provider: ${formatResearchProvider(session.provider)}`,
    `Retrieved: ${formatResearchTimestamp(session.retrievedAt).full}`,
    `Claim Verification: ${session.claimVerified ? "Verified" : "Not Run"}`,
    "",
    session.brief || "(No synthesis text returned.)",
  ];
  if (session.sources.length > 0) {
    lines.push("", "## Sources", "");
    for (const s of session.sources) {
      lines.push(`- ${formatCitationText(s)}`);
    }
  }
  return lines.join("\n");
}

export function formatResearchError(raw: unknown): string {
  const msg = String(raw ?? "").trim();
  if (!msg) return "Unable to reach the research backend.";
  if (/Connection refused|ECONNREFUSED|timed out|transport/i.test(msg)) {
    return "Cannot connect to local Hive research service.";
  }
  return msg.replace(/^Error:\s*/i, "");
}

