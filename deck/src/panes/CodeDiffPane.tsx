import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Columns2,
  Copy,
  FileCode2,
  FolderGit2,
  GitBranch,
  Play,
  RefreshCw,
  RotateCcw,
  Rows2,
  Search,
  ShieldAlert,
  Trash2,
  WifiOff,
  X,
} from "lucide-react";
import { PaneShell } from "../components/PaneShell";
import {
  classifyDiffError,
  computeDiffKpis,
  filterDiffFiles,
  formatFilesBreakdown,
  formatStatusBadge,
  parseCodeDiffSnapshot,
  type CodeDiffSnapshot,
  type DiffStatusFilter,
  type DiffViewMode,
  type ParsedDiffFile,
} from "../code-diff-helpers";

function clockLabel(d: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

export function CodeDiffPane() {
  const [snapshot, setSnapshot] = useState<CodeDiffSnapshot | null>(null);
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [viewMode, setViewMode] = useState<DiffViewMode>("unified");
  const [filterQuery, setFilterQuery] = useState("");
  const [statusFilter, setStatusFilter] = useState<DiffStatusFilter>("all");
  const [repoInput, setRepoInput] = useState("");
  const [activeRepoArg, setActiveRepoArg] = useState<string>("");

  const [loading, setLoading] = useState(true);
  const [checking, setChecking] = useState(false);
  const [mutating, setMutating] = useState(false);
  const [pendingAction, setPendingAction] = useState<"approve_merge" | "reject_clean" | null>(null);

  const [offline, setOffline] = useState(false);
  const [offlineDetail, setOfflineDetail] = useState<string | null>(null);
  const [boundaryError, setBoundaryError] = useState<{ summary: string; detail: string } | null>(
    null
  );
  const [partialError, setPartialError] = useState<{ summary: string; detail: string } | null>(
    null
  );
  const [actionNotice, setActionNotice] = useState<string | null>(null);
  const [lastSynced, setLastSynced] = useState<Date | null>(null);

  const [copiedTarget, setCopiedTarget] = useState<string | null>(null);
  const [sidebarScrolled, setSidebarScrolled] = useState(false);

  const filterInputRef = useRef<HTMLInputElement | null>(null);
  const repoInputRef = useRef<HTMLInputElement | null>(null);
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
          summary: "Clipboard copy failed.",
          detail: String(err),
        });
      }
    },
    [showCopied]
  );

  const loadSnapshot = useCallback(
    async (repoOverride?: string, runCargoCheck = false) => {
      const targetRepo = (repoOverride !== undefined ? repoOverride : activeRepoArg).trim();
      if (runCargoCheck) setChecking(true);
      else setLoading(true);
      setActionNotice(null);

      try {
        const args: Record<string, unknown> = {};
        if (targetRepo) args.repo = targetRepo;
        if (runCargoCheck) args.check = true;
        const res = await invoke<Record<string, unknown>>("hive_pane_action", {
          action: runCargoCheck ? "cargo_check" : "code_diff_snapshot",
          args,
        });

        if (res && res.ok === false) {
          const classified = classifyDiffError(res.error ?? "Snapshot failed");
          if (classified.kind === "boundary_rejected") {
            setOffline(false);
            setOfflineDetail(null);
            setPartialError(null);
            setBoundaryError({ summary: classified.summary, detail: classified.detail });
            setSnapshot(null);
            setSelectedPath(null);
            return;
          }
          if (classified.kind === "offline") {
            setOffline(true);
            setOfflineDetail(classified.detail);
            setBoundaryError(null);
            setPartialError(null);
            return;
          }
          setPartialError({ summary: classified.summary, detail: classified.detail });
          return;
        }

        const parsed = parseCodeDiffSnapshot(res);
        setOffline(false);
        setOfflineDetail(null);
        setBoundaryError(null);

        if (runCargoCheck && parsed.cargoCheck && !parsed.cargoCheck.ok) {
          const msg =
            parsed.cargoCheck.error ||
            (parsed.cargoCheck.code != null
              ? `Cargo check exited with status ${parsed.cargoCheck.code}.`
              : "Cargo check reported diagnostics.");
          setPartialError({
            summary: msg,
            detail:
              parsed.cargoCheck.diagnostics.length > 0
                ? parsed.cargoCheck.diagnostics.join("\n")
                : msg,
          });
        } else {
          setPartialError(null);
        }

        setSnapshot(parsed);
        setLastSynced(new Date());
        setSelectedPath((prev) => {
          if (prev && parsed.files.some((f) => f.path === prev)) return prev;
          return parsed.files[0]?.path ?? null;
        });
      } catch (err) {
        const classified = classifyDiffError(err);
        if (classified.kind === "boundary_rejected") {
          setOffline(false);
          setOfflineDetail(null);
          setPartialError(null);
          setBoundaryError({ summary: classified.summary, detail: classified.detail });
          setSnapshot(null);
          setSelectedPath(null);
        } else if (classified.kind === "offline") {
          setOffline(true);
          setOfflineDetail(classified.detail);
          setBoundaryError(null);
          setPartialError(null);
        } else if (runCargoCheck && snapshot) {
          setPartialError({
            summary: `Cargo check failed (${classified.summary}). Diff remains readable.`,
            detail: classified.detail,
          });
        } else if (!snapshot) {
          setOffline(true);
          setOfflineDetail(classified.detail);
        } else {
          setPartialError({
            summary: classified.summary,
            detail: classified.detail,
          });
        }
      } finally {
        setLoading(false);
        setChecking(false);
      }
    },
    [activeRepoArg, snapshot]
  );

  useEffect(() => {
    void loadSnapshot("", false);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const unlisten = listen("hud-update", (ev) => {
      const raw = ev.payload as Record<string, unknown> | null;
      const p = ((raw?.payload as Record<string, unknown>) || raw || {}) as Record<string, unknown>;
      if (typeof p.diff === "string" || Array.isArray(p.files)) {
        const parsed = parseCodeDiffSnapshot(p);
        setOffline(false);
        setBoundaryError(null);
        setSnapshot(parsed);
        setLastSynced(new Date());
        setSelectedPath((prev) => {
          if (prev && parsed.files.some((f) => f.path === prev)) return prev;
          return parsed.files[0]?.path ?? null;
        });
      }
    });
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, []);

  // Capture-phase keyboard handler: `/` focuses file filter; `Escape` clears filter / cancels confirm /
  // blurs active input WITHOUT letting PaneShell hide the CodeDiff window.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (pendingAction) {
          e.preventDefault();
          e.stopPropagation();
          e.stopImmediatePropagation();
          setPendingAction(null);
          return;
        }
        const activeEl = document.activeElement as HTMLElement | null;
        if (
          activeEl === filterInputRef.current ||
          activeEl === repoInputRef.current ||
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
  }, [pendingAction, filterQuery]);

  const visibleFiles = useMemo(
    () => filterDiffFiles(snapshot?.files ?? [], filterQuery, statusFilter),
    [snapshot, filterQuery, statusFilter]
  );

  const activeFile: ParsedDiffFile | null = useMemo(() => {
    if (visibleFiles.length === 0) return null;
    if (selectedPath) {
      const found = visibleFiles.find((f) => f.path === selectedPath);
      if (found) return found;
    }
    return visibleFiles[0];
  }, [visibleFiles, selectedPath]);

  const kpis = useMemo(() => computeDiffKpis(snapshot, visibleFiles), [snapshot, visibleFiles]);
  const hasActiveFilters = filterQuery.trim().length > 0 || statusFilter !== "all";

  const resetFilters = useCallback(() => {
    setFilterQuery("");
    setStatusFilter("all");
  }, []);

  const executeWorktreeAction = useCallback(
    async (action: "approve_merge" | "reject_clean") => {
      setMutating(true);
      setPendingAction(null);
      setPartialError(null);
      try {
        const res = await invoke<Record<string, unknown>>("worktree_action", {
          action,
          repo: activeRepoArg || null,
          runCheck: false,
        });
        if (res && res.ok === false) {
          setPartialError({
            summary: String(res.error ?? "Worktree action failed."),
            detail: JSON.stringify(res, null, 2),
          });
        } else {
          const summary =
            typeof res?.summary === "string" && res.summary.trim()
              ? res.summary.trim()
              : action === "approve_merge"
                ? `Applied commit ${String(res?.commit ?? "")}`.trim()
                : "Discarded uncommitted worktree changes.";
          setActionNotice(summary);
          window.setTimeout(() => setActionNotice(null), 4000);
          await loadSnapshot(activeRepoArg, false);
        }
      } catch (err) {
        const raw = String(err ?? "");
        const cleaned = raw.replace(/^Error:\s*/i, "").trim();
        setPartialError({
          summary: cleaned || "Worktree action failed.",
          detail: raw,
        });
      } finally {
        setMutating(false);
      }
    },
    [activeRepoArg, loadSnapshot]
  );

  const resetToDefaultWorkspace = useCallback(() => {
    setRepoInput("");
    setActiveRepoArg("");
    setBoundaryError(null);
    void loadSnapshot("", false);
  }, [loadSnapshot]);

  // Honest semantic status pill
  const checkFailed = snapshot?.cargoCheck?.ok === false;
  const shellStatus: "live" | "warn" | "error" | "idle" = offline || boundaryError
    ? "error"
    : partialError || checkFailed || checking
      ? "warn"
      : kpis.totalFiles > 0
        ? "warn"
        : "live";

  const shellStatusLabel = offline
    ? "OFFLINE"
    : boundaryError
      ? "BLOCKED"
      : checking
        ? "CHECKING"
        : checkFailed
          ? "CHECK FAILED"
          : partialError
            ? "DEGRADED"
            : kpis.totalFiles > 0
              ? `${kpis.totalFiles} CHANGED`
              : "CLEAN";

  const shellSubtitle = offline
    ? "Repository backend unreachable"
    : boundaryError
      ? "Workspace boundary enforced"
      : lastSynced
        ? `Code review workbench · Synced ${clockLabel(lastSynced)}`
        : "Code review workbench";

  const controlsDisabled = offline || Boolean(boundaryError);

  return (
    <PaneShell
      title="BUTTERSAUCE · CODE DIFF"
      subtitle={shellSubtitle}
      status={shellStatus}
      statusLabel={shellStatusLabel}
      headerActions={
        !offline ? (
          <div className="cd-header-actions">
            <button
              type="button"
              data-testid="diff-run-check"
              className="act-btn primary"
              disabled={checking || loading || Boolean(boundaryError)}
              onClick={() => void loadSnapshot(activeRepoArg, true)}
            >
              <Play size={11} />
              <span>{checking ? "Checking…" : "Run Check"}</span>
            </button>
            <button
              type="button"
              data-testid="diff-copy-full"
              className="act-btn"
              disabled={!snapshot?.rawDiff}
              onClick={() => void copyNative("full", snapshot?.rawDiff || "")}
            >
              {copiedTarget === "full" ? <Check size={11} /> : <Copy size={11} />}
              <span>{copiedTarget === "full" ? "Copied Diff" : "Copy Full Diff"}</span>
            </button>
            <button
              type="button"
              data-testid="diff-refresh-btn"
              className="act-btn"
              disabled={loading || checking}
              onClick={() => void loadSnapshot(activeRepoArg, false)}
            >
              <RefreshCw size={11} className={loading ? "spin" : ""} />
              <span>Refresh</span>
            </button>
          </div>
        ) : undefined
      }
    >
      <div className="cd-workbench" data-testid="diff-workbench">
        {/* Top 5-Card Overview KPI Bar */}
        <section className="cd-kpi-bar" data-testid="diff-kpi-bar">
          <div className="cd-kpi-card" data-testid="diff-kpi-repo">
            <div className="cd-kpi-top">
              <span className="cd-kpi-label">Repository</span>
              <span className={`cd-kpi-val ${controlsDisabled ? "muted" : ""}`}>
                {controlsDisabled ? "—" : snapshot?.repoName || "Workspace"}
              </span>
            </div>
            <div className="cd-kpi-sub cd-branch-sub">
              {offline ? (
                "Unavailable"
              ) : boundaryError ? (
                "Path rejected (HTTP 400)"
              ) : (
                <>
                  <GitBranch size={10} />
                  <span>{snapshot?.branch || "HEAD"}</span>
                </>
              )}
            </div>
          </div>

          <div className="cd-kpi-card" data-testid="diff-kpi-files">
            <div className="cd-kpi-top">
              <span className="cd-kpi-label">Changed Files</span>
              <span
                className={`cd-kpi-val ${controlsDisabled ? "muted" : kpis.totalFiles > 0 ? "info" : "ok"
                  }`}
              >
                {controlsDisabled
                  ? "—"
                  : hasActiveFilters
                    ? `${kpis.visibleFiles} / ${kpis.totalFiles}`
                    : `${kpis.totalFiles}`}
              </span>
            </div>
            <div className="cd-kpi-sub">
              {controlsDisabled ? "—" : formatFilesBreakdown(kpis)}
            </div>
          </div>

          <div className="cd-kpi-card" data-testid="diff-kpi-lines">
            <div className="cd-kpi-top">
              <span className="cd-kpi-label">Line Delta</span>
              <span className={`cd-kpi-val cd-delta-val ${controlsDisabled ? "muted" : ""}`}>
                {controlsDisabled ? (
                  "—"
                ) : kpis.totalFiles === 0 ? (
                  "0"
                ) : (
                  <>
                    <span className="cd-add-num">{`+${kpis.totalAdditions}`}</span>
                    <span className="cd-del-num">{`-${kpis.totalDeletions}`}</span>
                  </>
                )}
              </span>
            </div>
            <div className="cd-kpi-sub">
              {controlsDisabled
                ? "—"
                : snapshot?.diffTruncated
                  ? "Patch truncated at 12 KB"
                  : kpis.binaryCount > 0 && kpis.totalAdditions === 0 && kpis.totalDeletions === 0
                    ? "Binary changes only"
                    : "Computed from unified diff"}
            </div>
          </div>

          <div className="cd-kpi-card" data-testid="diff-kpi-check">
            <div className="cd-kpi-top">
              <span className="cd-kpi-label">Cargo Check</span>
              <span
                className={`cd-kpi-val ${controlsDisabled
                    ? "muted"
                    : checking
                      ? "warn"
                      : snapshot?.cargoCheck == null
                        ? "muted"
                        : snapshot.cargoCheck.ok
                          ? "ok"
                          : "err"
                  }`}
              >
                {controlsDisabled
                  ? "—"
                  : checking
                    ? "Running"
                    : snapshot?.cargoCheck == null
                      ? "Not Run"
                      : snapshot.cargoCheck.ok
                        ? "Pass"
                        : "Failed"}
              </span>
            </div>
            <div className="cd-kpi-sub">
              {controlsDisabled
                ? "—"
                : snapshot?.cargoCheck == null
                  ? "Click Run Check to verify"
                  : snapshot.cargoCheck.ok
                    ? "Exit 0 · No errors"
                    : `${snapshot.cargoCheck.diagnostics.length} diagnostics`}
            </div>
          </div>

          <div className="cd-kpi-card" data-testid="diff-kpi-review">
            <div className="cd-kpi-top">
              <span className="cd-kpi-label">Worktree</span>
              <span
                className={`cd-kpi-val ${offline
                    ? "muted"
                    : boundaryError
                      ? "err"
                      : kpis.totalFiles > 0
                        ? "warn"
                        : "ok"
                  }`}
              >
                {offline
                  ? "—"
                  : boundaryError
                    ? "Blocked"
                    : kpis.totalFiles > 0
                      ? "Review"
                      : "Clean"}
              </span>
            </div>
            <div className="cd-kpi-sub">
              {offline
                ? "—"
                : boundaryError
                  ? "Outside allowed root"
                  : actionNotice || (kpis.totalFiles > 0 ? "Merge / Reject guarded" : "No pending edits")}
            </div>
          </div>
        </section>

        {/* Toolbar: Unified/Split, File Filter, Status Chips, Repo Path Switcher */}
        <section className="cd-toolbar" data-testid="diff-toolbar">
          <div className="cd-toolbar-left">
            <div className="res-seg-group" data-testid="diff-view-toggle">
              <button
                type="button"
                data-testid="diff-mode-unified"
                className={`res-seg-btn${!controlsDisabled && viewMode === "unified" ? " active" : ""}`}
                disabled={controlsDisabled}
                onClick={() => setViewMode("unified")}
              >
                <Rows2 size={12} />
                <span>Unified</span>
              </button>
              <button
                type="button"
                data-testid="diff-mode-split"
                className={`res-seg-btn${!controlsDisabled && viewMode === "split" ? " active" : ""}`}
                disabled={controlsDisabled}
                onClick={() => setViewMode("split")}
              >
                <Columns2 size={12} />
                <span>Split</span>
              </button>
            </div>

            <div className="act-search-wrap cd-filter-wrap">
              <Search size={12} className="act-search-icon" />
              <input
                ref={filterInputRef}
                type="text"
                data-testid="diff-filter-input"
                className="act-search-input"
                disabled={controlsDisabled}
                value={filterQuery}
                onChange={(e) => setFilterQuery(e.target.value)}
                placeholder="Filter… (/)"
              />
              {filterQuery.length > 0 && !controlsDisabled ? (
                <button
                  type="button"
                  data-testid="diff-filter-clear"
                  className="act-search-clear"
                  aria-label="Clear file filter"
                  onClick={() => {
                    setFilterQuery("");
                    filterInputRef.current?.focus();
                  }}
                >
                  <X size={11} />
                </button>
              ) : null}
            </div>

            <div className="act-chip-group" data-testid="diff-status-chips">
              <button
                type="button"
                data-testid="diff-chip-all"
                className={`act-chip${!controlsDisabled && statusFilter === "all" ? " active" : ""}`}
                disabled={controlsDisabled}
                onClick={() => setStatusFilter("all")}
              >
                <span>All</span>
                <span className="act-chip-count">{controlsDisabled ? "—" : kpis.totalFiles}</span>
              </button>
              <button
                type="button"
                data-testid="diff-chip-modified"
                className={`act-chip${!controlsDisabled && statusFilter === "modified" ? " active" : ""}`}
                disabled={controlsDisabled}
                onClick={() => setStatusFilter("modified")}
              >
                <span>Mod</span>
                <span className="act-chip-count">
                  {controlsDisabled ? "—" : kpis.modifiedCount}
                </span>
              </button>
              <button
                type="button"
                data-testid="diff-chip-added"
                className={`act-chip ok${!controlsDisabled && statusFilter === "added" ? " active" : ""}`}
                disabled={controlsDisabled}
                onClick={() => setStatusFilter("added")}
              >
                <span>Add</span>
                <span className="act-chip-count">{controlsDisabled ? "—" : kpis.addedCount}</span>
              </button>
              <button
                type="button"
                data-testid="diff-chip-deleted"
                className={`act-chip err${!controlsDisabled && statusFilter === "deleted" ? " active" : ""}`}
                disabled={controlsDisabled}
                onClick={() => setStatusFilter("deleted")}
              >
                <span>Del</span>
                <span className="act-chip-count">{controlsDisabled ? "—" : kpis.deletedCount}</span>
              </button>
              <button
                type="button"
                data-testid="diff-chip-binary"
                className={`act-chip warn${!controlsDisabled && statusFilter === "binary" ? " active" : ""}`}
                disabled={controlsDisabled}
                onClick={() => setStatusFilter("binary")}
              >
                <span>Bin</span>
                <span className="act-chip-count">{controlsDisabled ? "—" : kpis.binaryCount}</span>
              </button>
            </div>
          </div>

          <div className="cd-toolbar-right">
            {hasActiveFilters && !controlsDisabled ? (
              <span className="res-visible-pill" data-testid="diff-visible-count">
                {`Showing ${kpis.visibleFiles} / ${kpis.totalFiles}`}
              </span>
            ) : null}
            {hasActiveFilters && !controlsDisabled && visibleFiles.length > 0 ? (
              <button
                type="button"
                data-testid="diff-reset-filters"
                className="act-btn"
                onClick={resetFilters}
              >
                <RotateCcw size={11} />
                <span>Reset</span>
              </button>
            ) : null}

            <form
              className="cd-repo-form"
              data-testid="diff-repo-form"
              onSubmit={(e) => {
                e.preventDefault();
                setActiveRepoArg(repoInput.trim());
                void loadSnapshot(repoInput.trim(), false);
              }}
            >
              <FolderGit2 size={12} className="cd-repo-icon" />
              <input
                ref={repoInputRef}
                type="text"
                data-testid="diff-repo-input"
                className="cd-repo-input"
                disabled={offline || loading}
                value={repoInput}
                onChange={(e) => setRepoInput(e.target.value)}
                placeholder="Repo path…"
              />
              <button
                type="submit"
                data-testid="diff-repo-load"
                className="act-btn cd-repo-btn"
                disabled={offline || loading}
              >
                Load
              </button>
            </form>
          </div>
        </section>

        {/* Partial Error Banner (e.g., cargo_check failed while diff remains readable) */}
        {!offline && !boundaryError && partialError ? (
          <div className="res-partial-banner" data-testid="diff-partial-error" role="alert">
            <div className="res-partial-left">
              <AlertTriangle size={14} />
              <span>{partialError.summary}</span>
            </div>
            <div className="res-partial-actions">
              <details className="act-details res-inline-details" data-testid="diff-partial-details">
                <summary>Diagnostics</summary>
                <pre>{partialError.detail}</pre>
              </details>
              <button
                type="button"
                data-testid="diff-partial-retry"
                className="act-btn primary"
                disabled={checking}
                onClick={() => void loadSnapshot(activeRepoArg, true)}
              >
                Retry Check
              </button>
              <button
                type="button"
                data-testid="diff-partial-dismiss"
                className="act-btn"
                onClick={() => setPartialError(null)}
              >
                Dismiss
              </button>
            </div>
          </div>
        ) : null}

        {/* Inline 2-Step Confirm Bar for Worktree Merge / Reject (Zero window.confirm) */}
        {pendingAction && !controlsDisabled ? (
          <div className="cd-confirm-bar" data-testid="diff-confirm-bar" role="alert">
            <div className="cd-confirm-text">
              <AlertTriangle size={13} />
              <span>
                {pendingAction === "approve_merge"
                  ? "Confirm approving and merging the pending worktree changes?"
                  : "Confirm rejecting and discarding the pending worktree changes?"}
              </span>
            </div>
            <div className="cd-confirm-actions">
              <button
                type="button"
                data-testid="diff-confirm-yes"
                className={`act-btn ${pendingAction === "reject_clean" ? "life-btn-danger" : "primary"}`}
                disabled={mutating}
                onClick={() => void executeWorktreeAction(pendingAction)}
              >
                {pendingAction === "approve_merge" ? "Confirm Merge" : "Confirm Reject"}
              </button>
              <button
                type="button"
                data-testid="diff-confirm-cancel"
                className="act-btn"
                onClick={() => setPendingAction(null)}
              >
                Cancel
              </button>
            </div>
          </div>
        ) : null}

        {/* Main Body: Offline | Boundary 400 | Clean | No-Match | Split Diff Workbench */}
        {offline ? (
          <div className="res-center-stage" data-testid="diff-offline-panel">
            <div className="res-empty-card">
              <WifiOff size={26} className="res-empty-icon err" />
              <div className="res-empty-title">Code Diff Offline</div>
              <div className="res-empty-body">
                Could not reach the local Hive repository service. Verify that buttersauce-hive is
                running and retry.
              </div>
              <button
                type="button"
                data-testid="diff-retry-connection"
                className="act-btn primary"
                onClick={() => void loadSnapshot(activeRepoArg, false)}
              >
                <RefreshCw size={12} />
                <span>Retry Connection</span>
              </button>
              <details className="act-details res-offline-details" data-testid="diff-offline-details">
                <summary>Technical Diagnostics</summary>
                <pre>{offlineDetail || "Connection refused on local Hive endpoint."}</pre>
              </details>
            </div>
          </div>
        ) : boundaryError ? (
          <div className="res-center-stage" data-testid="diff-boundary-panel">
            <div className="res-empty-card cd-boundary-card">
              <ShieldAlert size={26} className="res-empty-icon err" />
              <div className="res-empty-title">Repository Path Rejected (HTTP 400)</div>
              <div className="res-empty-body" data-testid="diff-boundary-message">
                {boundaryError.summary.split(/(`[^`]+`|'[^']+')/g).map((part, idx) =>
                  (part.startsWith("`") && part.endsWith("`")) ||
                    (part.startsWith("'") && part.endsWith("'")) ? (
                    <code key={idx} className="cd-inline-code">
                      {part.slice(1, -1)}
                    </code>
                  ) : (
                    <span key={idx}>{part}</span>
                  )
                )}
              </div>
              <button
                type="button"
                data-testid="diff-boundary-reset"
                className="act-btn primary"
                onClick={resetToDefaultWorkspace}
              >
                <RotateCcw size={12} />
                <span>Reset to Default Workspace</span>
              </button>
              <details className="act-details res-offline-details">
                <summary>Boundary Diagnostics</summary>
                <pre>{boundaryError.detail}</pre>
              </details>
            </div>
          </div>
        ) : kpis.totalFiles === 0 ? (
          <div className="res-center-stage" data-testid="diff-clean-panel">
            <div className="res-empty-card">
              <CheckCircle2 size={26} className="cd-clean-icon" />
              <div className="res-empty-title">Working Tree Clean</div>
              <div className="res-empty-body">
                {`No uncommitted diffs on branch ${snapshot?.branch || "HEAD"} in ${snapshot?.repoName || "workspace"
                  }.`}
              </div>
              <button
                type="button"
                className="act-btn"
                onClick={() => void loadSnapshot(activeRepoArg, false)}
              >
                <RefreshCw size={12} />
                <span>Refresh Snapshot</span>
              </button>
            </div>
          </div>
        ) : visibleFiles.length === 0 ? (
          <div className="res-center-stage" data-testid="diff-nomatch-panel">
            <div className="res-empty-card">
              <Search size={22} className="res-empty-icon" />
              <div className="res-empty-title">No Matching Files</div>
              <div className="res-empty-body">
                Adjust or reset your file filter or status chip to view changed files in this
                repository.
              </div>
              <button
                type="button"
                data-testid="diff-empty-reset"
                className="act-btn primary"
                onClick={resetFilters}
              >
                <RotateCcw size={12} />
                <span>Reset Filters</span>
              </button>
            </div>
          </div>
        ) : (
          <div className="cd-workspace" data-testid="diff-workspace">
            {/* Left File List Sidebar */}
            <aside className="cd-sidebar" data-testid="diff-sidebar">
              <div className="cd-sidebar-head">
                <span className="cd-sidebar-title">Changed Files</span>
                <span className="cd-sidebar-count">{`${visibleFiles.length}`}</span>
              </div>
              <div className={`cd-sidebar-scroll-wrap${sidebarScrolled ? " scrolled" : ""}`}>
                <div
                  className="cd-file-list hud-scroll"
                  data-testid="diff-file-list"
                  onScroll={(e) => setSidebarScrolled(e.currentTarget.scrollTop > 4)}
                >
                  {visibleFiles.map((f) => {
                    const isSel = activeFile?.path === f.path;
                    const badge = formatStatusBadge(f.status);
                    return (
                      <button
                        key={f.path}
                        type="button"
                        data-testid={`diff-file-${f.path}`}
                        className={`cd-file-row${isSel ? " selected" : ""}`}
                        onClick={() => setSelectedPath(f.path)}
                      >
                        <div className="cd-file-row-top">
                          <span className={`act-badge ${badge.tone} cd-status-pill`}>
                            {badge.short}
                          </span>
                          <span className="cd-file-name">{f.name}</span>
                          <span className="cd-file-stats">
                            {f.binary ? (
                              <span className="cd-bin-stat">BIN</span>
                            ) : (
                              <>
                                {f.additions != null && f.additions > 0 ? (
                                  <span className="cd-add-num">{`+${f.additions}`}</span>
                                ) : null}
                                {f.deletions != null && f.deletions > 0 ? (
                                  <span className="cd-del-num">{`-${f.deletions}`}</span>
                                ) : null}
                              </>
                            )}
                          </span>
                        </div>
                        {f.dir ? <div className="cd-file-dir">{f.dir}</div> : null}
                      </button>
                    );
                  })}
                </div>
              </div>

              <div className="cd-sidebar-footer">
                <button
                  type="button"
                  data-testid="diff-approve-merge"
                  className="act-btn cd-foot-btn"
                  disabled={mutating || kpis.totalFiles === 0}
                  onClick={() => setPendingAction("approve_merge")}
                >
                  <Check size={11} />
                  <span>Merge</span>
                </button>
                <button
                  type="button"
                  data-testid="diff-reject-clean"
                  className="act-btn life-btn-danger cd-foot-btn"
                  disabled={mutating || kpis.totalFiles === 0}
                  onClick={() => setPendingAction("reject_clean")}
                >
                  <Trash2 size={11} />
                  <span>Reject</span>
                </button>
              </div>
            </aside>

            {/* Right Diff Viewer */}
            <section className="cd-viewer" data-testid="diff-viewer">
              {activeFile ? (
                <>
                  <div className="cd-viewer-head" data-testid="diff-file-header">
                    <div className="cd-viewer-head-left">
                      <FileCode2 size={14} className="cd-file-icon" />
                      <span className="cd-viewer-path" data-testid="diff-active-path">
                        {activeFile.path}
                      </span>
                      <span className={`act-badge ${formatStatusBadge(activeFile.status).tone}`}>
                        {formatStatusBadge(activeFile.status).label}
                      </span>
                      {!activeFile.binary ? (
                        <span className="cd-viewer-stats">
                          <span className="cd-add-num">{`+${activeFile.additions ?? 0}`}</span>
                          <span className="cd-del-num">{`-${activeFile.deletions ?? 0}`}</span>
                        </span>
                      ) : null}
                    </div>
                    <div className="cd-viewer-head-right">
                      <button
                        type="button"
                        data-testid="diff-copy-path"
                        className="act-btn"
                        onClick={() => void copyNative("path", activeFile.path)}
                      >
                        {copiedTarget === "path" ? <Check size={11} /> : <Copy size={11} />}
                        <span>{copiedTarget === "path" ? "Copied Path" : "Copy Path"}</span>
                      </button>
                      <button
                        type="button"
                        data-testid="diff-copy-file"
                        className="act-btn"
                        disabled={!activeFile.rawDiff}
                        onClick={() => void copyNative("file", activeFile.rawDiff)}
                      >
                        {copiedTarget === "file" ? <Check size={11} /> : <Copy size={11} />}
                        <span>{copiedTarget === "file" ? "Copied File Diff" : "Copy File Diff"}</span>
                      </button>
                    </div>
                  </div>

                  {snapshot?.diffTruncated ? (
                    <div className="cd-trunc-banner" data-testid="diff-truncated-banner">
                      <AlertTriangle size={12} />
                      <span>
                        Unified patch truncated at 12,000 characters by Hive snapshot limit. File
                        list and line counts remain exact.
                      </span>
                    </div>
                  ) : null}

                  {activeFile.binary ? (
                    <div className="cd-binary-stage" data-testid="diff-binary-notice">
                      <div className="res-empty-card">
                        <FileCode2 size={24} className="res-empty-icon" />
                        <div className="res-empty-title">Binary File Changed</div>
                        <div className="res-empty-body">
                          {`${activeFile.path} contains binary data and is not rendered as a text diff.`}
                        </div>
                      </div>
                    </div>
                  ) : !activeFile.hasPatchBody || activeFile.lines.length === 0 ? (
                    <div className="cd-binary-stage" data-testid="diff-no-hunks-notice">
                      <div className="res-empty-card">
                        <FileCode2 size={24} className="res-empty-icon" />
                        <div className="res-empty-title">
                          {snapshot?.diffTruncated
                            ? "Diff Hunks Omitted by Truncation"
                            : "No Text Hunks Available"}
                        </div>
                        <div className="res-empty-body">
                          {snapshot?.diffTruncated
                            ? "This file appears beyond the 12,000-character snapshot patch budget."
                            : "File mode or metadata changed without textual hunk lines."}
                        </div>
                      </div>
                    </div>
                  ) : viewMode === "unified" ? (
                    <div className="cd-code-scroll hud-scroll" data-testid="diff-unified-view">
                      <div className="cd-code-inner">
                        {activeFile.lines.map((line, idx) => (
                          <div key={idx} className={`cd-uline ${line.kind}`}>
                            <span className="cd-gutter">
                              {line.oldNum != null ? `${line.oldNum}` : ""}
                            </span>
                            <span className="cd-gutter">
                              {line.newNum != null ? `${line.newNum}` : ""}
                            </span>
                            <span className="cd-sign">
                              {line.kind === "add"
                                ? "+"
                                : line.kind === "del"
                                  ? "-"
                                  : " "}
                            </span>
                            <span className="cd-code-text">{line.text || " "}</span>
                          </div>
                        ))}
                      </div>
                    </div>
                  ) : (
                    <div className="cd-code-scroll hud-scroll" data-testid="diff-split-view">
                      <div className="cd-split-inner">
                        {activeFile.splitRows.map((row, idx) =>
                          row.kind === "hunk" ? (
                            <div key={idx} className="cd-split-hunk">
                              {row.hunkHeader}
                            </div>
                          ) : (
                            <div key={idx} className="cd-split-row">
                              <div className={`cd-split-cell ${row.left?.kind || "empty"}`}>
                                <span className="cd-gutter">
                                  {row.left?.num != null ? `${row.left.num}` : ""}
                                </span>
                                <span className="cd-sign">
                                  {row.left?.kind === "del" ? "-" : " "}
                                </span>
                                <span className="cd-code-text">{row.left?.text || " "}</span>
                              </div>
                              <div className={`cd-split-cell ${row.right?.kind || "empty"}`}>
                                <span className="cd-gutter">
                                  {row.right?.num != null ? `${row.right.num}` : ""}
                                </span>
                                <span className="cd-sign">
                                  {row.right?.kind === "add" ? "+" : " "}
                                </span>
                                <span className="cd-code-text">{row.right?.text || " "}</span>
                              </div>
                            </div>
                          )
                        )}
                      </div>
                    </div>
                  )}
                </>
              ) : null}
            </section>
          </div>
        )}
      </div>
    </PaneShell>
  );
}
