export type DiffFileStatus = "modified" | "added" | "deleted" | "renamed" | "binary";
export type DiffStatusFilter = "all" | "modified" | "added" | "deleted" | "binary";
export type DiffViewMode = "unified" | "split";
export type DiffLineKind = "context" | "add" | "del" | "hunk" | "meta";

export interface DiffHunkLine {
  kind: DiffLineKind;
  oldNum: number | null;
  newNum: number | null;
  text: string;
  raw: string;
}

export interface SplitDiffCell {
  num: number | null;
  text: string;
  kind: "context" | "add" | "del" | "empty";
}

export interface SplitDiffRow {
  kind: "hunk" | "pair";
  hunkHeader?: string;
  left?: SplitDiffCell;
  right?: SplitDiffCell;
}

export interface ParsedDiffFile {
  path: string;
  dir: string;
  name: string;
  status: DiffFileStatus;
  additions: number | null;
  deletions: number | null;
  binary: boolean;
  rawDiff: string;
  lines: DiffHunkLine[];
  splitRows: SplitDiffRow[];
  hasPatchBody: boolean;
}

export interface CargoCheckResult {
  ok: boolean;
  code: number | null;
  diagnostics: string[];
  error: string | null;
}

export interface CodeDiffSnapshot {
  repo: string;
  repoName: string;
  branch: string;
  files: ParsedDiffFile[];
  rawDiff: string;
  diffTruncated: boolean;
  cargoCheck: CargoCheckResult | null;
}

export interface DiffKpis {
  totalFiles: number;
  visibleFiles: number;
  modifiedCount: number;
  addedCount: number;
  deletedCount: number;
  renamedCount: number;
  binaryCount: number;
  totalAdditions: number;
  totalDeletions: number;
}

export type DiffErrorKind = "boundary_rejected" | "offline" | "partial";

export function splitRepoPath(rawPath: string): { dir: string; name: string } {
  const clean = rawPath.replace(/\\/g, "/").replace(/^\/+/, "");
  const idx = clean.lastIndexOf("/");
  if (idx < 0) return { dir: "", name: clean || "—" };
  return { dir: clean.slice(0, idx + 1), name: clean.slice(idx + 1) };
}

export function repoBasename(repoPath: string): string {
  const trimmed = repoPath.trim().replace(/\/+$/, "");
  if (!trimmed) return "Workspace";
  const parts = trimmed.split("/");
  return parts[parts.length - 1] || trimmed;
}

export function formatStatusBadge(status: DiffFileStatus): { short: string; label: string; tone: "info" | "ok" | "err" | "warn" } {
  switch (status) {
    case "added":
      return { short: "A", label: "Added", tone: "ok" };
    case "deleted":
      return { short: "D", label: "Deleted", tone: "err" };
    case "renamed":
      return { short: "R", label: "Renamed", tone: "info" };
    case "binary":
      return { short: "BIN", label: "Binary", tone: "warn" };
    default:
      return { short: "M", label: "Modified", tone: "info" };
  }
}

function parseHunkLines(rawSectionLines: string[]): {
  lines: DiffHunkLine[];
  additions: number;
  deletions: number;
  status: DiffFileStatus;
  binary: boolean;
} {
  const lines: DiffHunkLine[] = [];
  let additions = 0;
  let deletions = 0;
  let oldLine = 0;
  let newLine = 0;
  let inHunk = false;
  let binary = false;
  let isNewFile = false;
  let isDeletedFile = false;
  let isRenamed = false;

  for (const raw of rawSectionLines) {
    if (
      raw.startsWith("Binary files ") ||
      raw.startsWith("GIT binary patch")
    ) {
      binary = true;
      continue;
    }
    if (raw.startsWith("new file mode ") || raw === "--- /dev/null") {
      isNewFile = true;
      continue;
    }
    if (raw.startsWith("deleted file mode ") || raw === "+++ /dev/null") {
      isDeletedFile = true;
      continue;
    }
    if (raw.startsWith("rename from ") || raw.startsWith("rename to ")) {
      isRenamed = true;
      continue;
    }
    if (
      raw.startsWith("diff --git ") ||
      raw.startsWith("index ") ||
      raw.startsWith("old mode ") ||
      raw.startsWith("new mode ") ||
      raw.startsWith("similarity index ") ||
      raw.startsWith("--- ") ||
      raw.startsWith("+++ ")
    ) {
      continue;
    }
    if (raw.startsWith("@@")) {
      const m = /^@@\s+-(\d+)(?:,\d+)?\s+\+(\d+)(?:,\d+)?\s+@@/.exec(raw);
      if (m) {
        oldLine = Number(m[1]);
        newLine = Number(m[2]);
      }
      inHunk = true;
      lines.push({ kind: "hunk", oldNum: null, newNum: null, text: raw, raw });
      continue;
    }
    if (!inHunk) continue;
    if (raw.startsWith("\\ No newline at end of file")) {
      lines.push({ kind: "meta", oldNum: null, newNum: null, text: raw, raw });
      continue;
    }
    if (raw.startsWith("+")) {
      additions += 1;
      lines.push({ kind: "add", oldNum: null, newNum: newLine, text: raw.slice(1), raw });
      newLine += 1;
    } else if (raw.startsWith("-")) {
      deletions += 1;
      lines.push({ kind: "del", oldNum: oldLine, newNum: null, text: raw.slice(1), raw });
      oldLine += 1;
    } else {
      const text = raw.startsWith(" ") ? raw.slice(1) : raw;
      lines.push({ kind: "context", oldNum: oldLine, newNum: newLine, text, raw });
      oldLine += 1;
      newLine += 1;
    }
  }

  const status: DiffFileStatus = binary
    ? "binary"
    : isNewFile
      ? "added"
      : isDeletedFile
        ? "deleted"
        : isRenamed
          ? "renamed"
          : "modified";

  return { lines, additions, deletions, status, binary };
}

export function buildSplitRows(lines: DiffHunkLine[]): SplitDiffRow[] {
  const rows: SplitDiffRow[] = [];
  let i = 0;
  while (i < lines.length) {
    const cur = lines[i];
    if (cur.kind === "hunk") {
      rows.push({ kind: "hunk", hunkHeader: cur.text });
      i += 1;
      continue;
    }
    if (cur.kind === "context" || cur.kind === "meta") {
      rows.push({
        kind: "pair",
        left: { num: cur.oldNum, text: cur.text, kind: "context" },
        right: { num: cur.newNum, text: cur.text, kind: "context" },
      });
      i += 1;
      continue;
    }
    // Pair consecutive del + add lines side-by-side
    const dels: DiffHunkLine[] = [];
    const adds: DiffHunkLine[] = [];
    while (i < lines.length && lines[i].kind === "del") {
      dels.push(lines[i]);
      i += 1;
    }
    while (i < lines.length && lines[i].kind === "add") {
      adds.push(lines[i]);
      i += 1;
    }
    const maxLen = Math.max(dels.length, adds.length);
    for (let k = 0; k < maxLen; k++) {
      const d = dels[k];
      const a = adds[k];
      rows.push({
        kind: "pair",
        left: d
          ? { num: d.oldNum, text: d.text, kind: "del" }
          : { num: null, text: "", kind: "empty" },
        right: a
          ? { num: a.newNum, text: a.text, kind: "add" }
          : { num: null, text: "", kind: "empty" },
      });
    }
  }
  return rows;
}

function parseRawUnifiedSections(rawDiff: string): Map<string, string[]> {
  const sections = new Map<string, string[]>();
  if (!rawDiff.trim()) return sections;
  let curPath: string | null = null;
  let buf: string[] = [];

  const flush = () => {
    if (curPath) {
      sections.set(curPath, buf);
    }
  };

  for (const line of rawDiff.split("\n")) {
    if (line.startsWith("diff --git ")) {
      flush();
      const bIdx = line.indexOf(" b/");
      curPath = bIdx >= 0 ? line.slice(bIdx + 3).trim() : line.slice(11).trim();
      buf = [line];
      continue;
    }
    if (!curPath) {
      curPath = "workspace.patch";
      buf = [];
    }
    buf.push(line);
  }
  flush();
  return sections;
}

export function parseCargoCheck(raw: unknown): CargoCheckResult | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const ok = obj.ok === true;
  const code = typeof obj.code === "number" && Number.isFinite(obj.code) ? obj.code : null;
  const diagnostics = Array.isArray(obj.diagnostics)
    ? obj.diagnostics.map((d) => String(d)).filter((s) => s.trim().length > 0)
    : [];
  const error = typeof obj.error === "string" && obj.error.trim() ? obj.error.trim() : null;
  return { ok, code, diagnostics, error };
}

export function parseCodeDiffSnapshot(payload: unknown): CodeDiffSnapshot {
  const obj = (payload && typeof payload === "object" ? payload : {}) as Record<string, unknown>;
  const repo = typeof obj.repo === "string" ? obj.repo.trim() : "";
  const branch = typeof obj.branch === "string" && obj.branch.trim() ? obj.branch.trim() : "HEAD";
  const rawDiff = typeof obj.diff === "string" ? obj.diff : "";
  const diffTruncated = obj.truncated === true || rawDiff.length >= 12_000;
  const cargoCheck = parseCargoCheck(obj.cargo_check);

  const sectionMap = parseRawUnifiedSections(rawDiff);
  const files: ParsedDiffFile[] = [];
  const seen = new Set<string>();

  const numstatList = Array.isArray(obj.files) ? obj.files : [];
  for (const item of numstatList) {
    if (!item || typeof item !== "object") continue;
    const f = item as Record<string, unknown>;
    const filePath = typeof f.path === "string" ? f.path.trim() : "";
    if (!filePath || seen.has(filePath)) continue;
    seen.add(filePath);

    const addedRaw = String(f.added ?? "").trim();
    const removedRaw = String(f.removed ?? "").trim();
    const numstatBinary = addedRaw === "-" && removedRaw === "-";
    const numAdded = !numstatBinary && addedRaw !== "" && Number.isFinite(Number(addedRaw))
      ? Number(addedRaw)
      : null;
    const numRemoved = !numstatBinary && removedRaw !== "" && Number.isFinite(Number(removedRaw))
      ? Number(removedRaw)
      : null;

    const sectionLines = sectionMap.get(filePath) ?? [];
    const parsed = parseHunkLines(sectionLines);
    const binary = numstatBinary || parsed.binary;
    const explicitStatus = typeof f.status === "string" ? f.status.trim().toLowerCase() : "";
    let status: DiffFileStatus = binary
      ? "binary"
      : explicitStatus === "added" || explicitStatus === "a"
        ? "added"
        : explicitStatus === "deleted" || explicitStatus === "d"
          ? "deleted"
          : explicitStatus === "renamed" || explicitStatus === "r"
            ? "renamed"
            : parsed.status;

    if (!binary && status === "modified" && sectionLines.length === 0) {
      if (numAdded != null && numAdded > 0 && numRemoved === 0 && explicitStatus === "added") {
        status = "added";
      }
    }

    const { dir, name } = splitRepoPath(filePath);
    files.push({
      path: filePath,
      dir,
      name,
      status,
      additions: binary ? null : numAdded ?? parsed.additions,
      deletions: binary ? null : numRemoved ?? parsed.deletions,
      binary,
      rawDiff: sectionLines.join("\n"),
      lines: binary ? [] : parsed.lines,
      splitRows: binary ? [] : buildSplitRows(parsed.lines),
      hasPatchBody: sectionLines.length > 0,
    });
  }

  // Also include any files present in rawDiff that were not in numstatList
  for (const [filePath, sectionLines] of sectionMap.entries()) {
    if (seen.has(filePath)) continue;
    seen.add(filePath);
    const parsed = parseHunkLines(sectionLines);
    const { dir, name } = splitRepoPath(filePath);
    files.push({
      path: filePath,
      dir,
      name,
      status: parsed.status,
      additions: parsed.binary ? null : parsed.additions,
      deletions: parsed.binary ? null : parsed.deletions,
      binary: parsed.binary,
      rawDiff: sectionLines.join("\n"),
      lines: parsed.binary ? [] : parsed.lines,
      splitRows: parsed.binary ? [] : buildSplitRows(parsed.lines),
      hasPatchBody: true,
    });
  }

  return {
    repo,
    repoName: repoBasename(repo),
    branch,
    files,
    rawDiff,
    diffTruncated,
    cargoCheck,
  };
}

export function filterDiffFiles(
  files: ParsedDiffFile[],
  query: string,
  statusFilter: DiffStatusFilter
): ParsedDiffFile[] {
  const q = query.trim().toLowerCase();
  return files.filter((f) => {
    if (statusFilter === "modified" && f.status !== "modified" && f.status !== "renamed") {
      return false;
    }
    if (statusFilter === "added" && f.status !== "added") return false;
    if (statusFilter === "deleted" && f.status !== "deleted") return false;
    if (statusFilter === "binary" && !f.binary) return false;
    if (!q) return true;
    return f.path.toLowerCase().includes(q) || f.name.toLowerCase().includes(q);
  });
}

export function computeDiffKpis(
  snapshot: CodeDiffSnapshot | null,
  visibleFiles: ParsedDiffFile[]
): DiffKpis {
  const all = snapshot?.files ?? [];
  let modifiedCount = 0;
  let addedCount = 0;
  let deletedCount = 0;
  let renamedCount = 0;
  let binaryCount = 0;
  let totalAdditions = 0;
  let totalDeletions = 0;

  for (const f of all) {
    if (f.binary || f.status === "binary") binaryCount += 1;
    else if (f.status === "added") addedCount += 1;
    else if (f.status === "deleted") deletedCount += 1;
    else if (f.status === "renamed") renamedCount += 1;
    else modifiedCount += 1;

    if (f.additions != null) totalAdditions += f.additions;
    if (f.deletions != null) totalDeletions += f.deletions;
  }

  return {
    totalFiles: all.length,
    visibleFiles: visibleFiles.length,
    modifiedCount: modifiedCount + renamedCount,
    addedCount,
    deletedCount,
    renamedCount,
    binaryCount,
    totalAdditions,
    totalDeletions,
  };
}

/** Mathematically reconciled breakdown summing to 100% of totalFiles. */
export function formatFilesBreakdown(kpis: DiffKpis): string {
  if (kpis.totalFiles === 0) return "Working tree clean";
  const parts: string[] = [];
  const modOnly = Math.max(0, kpis.modifiedCount - kpis.renamedCount);
  if (modOnly > 0) parts.push(`${modOnly} mod`);
  if (kpis.renamedCount > 0) parts.push(`${kpis.renamedCount} ren`);
  if (kpis.addedCount > 0) parts.push(`${kpis.addedCount} add`);
  if (kpis.deletedCount > 0) parts.push(`${kpis.deletedCount} del`);
  if (kpis.binaryCount > 0) parts.push(`${kpis.binaryCount} bin`);
  return parts.join(" · ");
}

export function classifyDiffError(raw: unknown): { kind: DiffErrorKind; summary: string; detail: string } {
  const detail = String(raw ?? "").trim() || "Unknown repository error";
  if (
    /outside allowed workspace root|not a directory|not a git repository|failed to canonicalize|HTTP 400/i.test(
      detail
    )
  ) {
    const clean = detail.replace(/^Error:\s*/i, "").replace(/^HTTP 400:\s*/i, "");
    return {
      kind: "boundary_rejected",
      summary: clean || "Repository path rejected by workspace security boundary.",
      detail,
    };
  }
  if (/Connection refused|ECONNREFUSED|connect timed out|transport|HTTP 503|unreachable/i.test(detail)) {
    return {
      kind: "offline",
      summary: "Cannot connect to local Hive repository service.",
      detail,
    };
  }
  return {
    kind: "partial",
    summary: detail.replace(/^Error:\s*/i, ""),
    detail,
  };
}
