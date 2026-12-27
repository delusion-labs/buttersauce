import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Cpu,
  GitBranch,
  GitCompare,
  Play,
  Plus,
  RefreshCw,
  ShieldCheck,
  Wrench,
  XCircle,
} from "lucide-react";
import { type WorkspaceViewId } from "../components/WorkspaceContext";

interface SentinelDiagnostic {
  level: string;
  file: string;
  line: number;
  message: string;
}

interface SentinelStatus {
  cargo_check_enabled: boolean;
  cpu_pct: number;
  load_1m: number;
  gpu_util: number;
  gpu_free_mb: number;
  branch: string;
  dirty_files: number;
  last_check_ms: number | null;
  diagnostics: SentinelDiagnostic[];
}

interface MissionItem {
  id: string;
  goal: string;
  status: string;
  created_at?: string;
  updated_at?: string;
  error?: string | null;
  approval_required?: boolean;
  steps?: Array<{ id?: string; title?: string; status?: string; detail?: string }>;
}

interface MissionsPaneProps {
  onNavigate?: (view: WorkspaceViewId) => void;
}

function formatMissionStatus(raw: string): string {
  const s = (raw || "").toLowerCase();
  if (s === "completed" || s === "done" || s === "succeeded") return "Completed";
  if (s === "running" || s === "in_progress") return "Running";
  if (s === "awaiting_approval" || s === "pending_approval") return "Awaiting Approval";
  if (s === "failed" || s === "error") return "Failed";
  if (s === "cancelled" || s === "canceled") return "Cancelled";
  return raw ? raw.charAt(0).toUpperCase() + raw.slice(1).replace(/_/g, " ") : "Queued";
}

export function MissionsPane({ onNavigate }: MissionsPaneProps) {
  const [sentinel, setSentinel] = useState<SentinelStatus | null>(null);
  const [missions, setMissions] = useState<MissionItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [checkingCargo, setCheckingCargo] = useState(false);
  const [goalInput, setGoalInput] = useState("");
  const [requireApproval, setRequireApproval] = useState(true);
  const [creating, setCreating] = useState(false);
  const [banner, setBanner] = useState<{ kind: "ok" | "err"; text: string } | null>(null);

  const loadAll = useCallback(async () => {
    setLoading(true);
    try {
      const [sentRes, misRes] = await Promise.all([
        invoke<Record<string, unknown>>("hive_sentinel_status").catch(() => null),
        invoke<Record<string, unknown>>("hive_missions_list").catch(() => null),
      ]);
      if (sentRes && sentRes.ok) {
        setSentinel({
          cargo_check_enabled: Boolean(sentRes.cargo_check_enabled),
          cpu_pct: Number(sentRes.cpu_pct ?? 0),
          load_1m: Number(sentRes.load_1m ?? 0),
          gpu_util: Number(sentRes.gpu_util ?? 0),
          gpu_free_mb: Number(sentRes.gpu_free_mb ?? 0),
          branch: String(sentRes.branch ?? "—"),
          dirty_files: Number(sentRes.dirty_files ?? 0),
          last_check_ms: typeof sentRes.last_check_ms === "number" ? sentRes.last_check_ms : null,
          diagnostics: Array.isArray(sentRes.diagnostics)
            ? (sentRes.diagnostics as SentinelDiagnostic[])
            : [],
        });
      }
      if (misRes) {
        const list = Array.isArray(misRes.missions)
          ? (misRes.missions as MissionItem[])
          : Array.isArray(misRes)
            ? (misRes as MissionItem[])
            : [];
        setMissions(list);
      }
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const handleToggleSentinelCargo = async (enabled: boolean) => {
    try {
      await invoke("hive_sentinel_cargo_check", {
        payload: { cargo_check_enabled: enabled, run_now: false },
      });
      await loadAll();
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    }
  };

  const handleRunCargoCheck = async () => {
    setCheckingCargo(true);
    setBanner(null);
    try {
      const res = await invoke<Record<string, unknown>>("hive_sentinel_cargo_check", {
        payload: { run_now: true },
      });
      const passed = Boolean(res?.passed);
      const count = Number(res?.count ?? 0);
      const elapsed = Number(res?.elapsed_ms ?? 0);
      setBanner({
        kind: passed ? "ok" : "err",
        text: passed
          ? `Sentinel cargo check passed cleanly in ${elapsed} ms.`
          : `Sentinel found ${count} compiler diagnostic(s) in ${elapsed} ms.`,
      });
      await loadAll();
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    } finally {
      setCheckingCargo(false);
    }
  };

  const handleCreateMission = async (goalOverride?: string) => {
    const clean = (goalOverride ?? goalInput).trim();
    if (!clean) return;
    setCreating(true);
    setBanner(null);
    try {
      await invoke("hive_mission_create", {
        goal: clean,
        approvalRequired: requireApproval,
      });
      if (!goalOverride) setGoalInput("");
      setBanner({ kind: "ok", text: `Mission queued: "${clean.slice(0, 72)}"` });
      await loadAll();
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    } finally {
      setCreating(false);
    }
  };

  const handleMissionAction = async (missionId: string, action: "approve" | "cancel") => {
    setBanner(null);
    try {
      await invoke("hive_mission_action", { missionId, action });
      setBanner({
        kind: "ok",
        text: action === "approve" ? `Approved mission ${missionId.slice(0, 8)}.` : `Cancelled mission ${missionId.slice(0, 8)}.`,
      });
      await loadAll();
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    }
  };

  return (
    <div className="settings-root" data-testid="missions-pane">
      <div className="settings-header">
        <div>
          <h1 className="settings-title">Missions & Sentinel</h1>
          <div className="settings-subtitle">
            Durable Multi-Step DAG Missions, Worktree Execution, and Zero-Prompt Sentinel Diagnostics
          </div>
        </div>
        <div className="settings-header-actions">
          {onNavigate ? (
            <button
              type="button"
              className="hud-btn"
              data-testid="missions-open-diff-btn"
              onClick={() => onNavigate("code_diff")}
            >
              <GitCompare size={13} /> Review Code Diff
            </button>
          ) : null}
          <button
            type="button"
            className="hud-btn"
            data-testid="missions-refresh-btn"
            onClick={() => void loadAll()}
            disabled={loading}
          >
            <RefreshCw size={13} className={loading ? "spin" : ""} /> Refresh
          </button>
        </div>
      </div>

      {banner ? (
        <div className={`settings-banner ${banner.kind}`} data-testid="missions-banner">
          {banner.text}
        </div>
      ) : null}

      <div className="settings-content hud-scroll">
        {/* Sentinel Live Diagnostics Card */}
        <section className="settings-card" data-testid="sentinel-card">
          <div className="settings-card-head">
            <div>
              <h2 className="settings-card-title">
                <Cpu size={14} style={{ verticalAlign: "-2px", marginRight: 6 }} />
                Sentinel Diagnostics
              </h2>
              <p className="settings-card-desc">
                Background workspace watcher for CPU/VRAM pressure and sandboxed cargo check compiler diagnostics.
              </p>
            </div>
            <div className="settings-inline-row">
              <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: 12 }}>
                <input
                  type="checkbox"
                  data-testid="sentinel-auto-cargo"
                  checked={Boolean(sentinel?.cargo_check_enabled)}
                  onChange={(e) => void handleToggleSentinelCargo(e.target.checked)}
                />
                Auto cargo check on dirty tree
              </label>
              <button
                type="button"
                className="hud-btn primary"
                data-testid="sentinel-run-check-btn"
                disabled={checkingCargo}
                onClick={() => void handleRunCargoCheck()}
              >
                <Wrench size={13} /> {checkingCargo ? "Checking…" : "Run Cargo Check"}
              </button>
            </div>
          </div>

          <div className="settings-inline-row" style={{ gap: 14, flexWrap: "wrap", marginTop: 6 }}>
            <span className="settings-status-pill ok mono" data-testid="sentinel-branch-pill">
              <GitBranch size={11} style={{ marginRight: 4 }} />
              {sentinel?.branch || "—"} ({sentinel?.dirty_files ?? 0} dirty)
            </span>
            <span className="settings-doctor-detail mono">
              CPU {sentinel ? `${sentinel.cpu_pct.toFixed(1)}%` : "—"} · Load {sentinel ? sentinel.load_1m.toFixed(2) : "—"}
            </span>
            <span className="settings-doctor-detail mono">
              GPU {sentinel ? `${sentinel.gpu_util}% · ${sentinel.gpu_free_mb} MiB free` : "—"}
            </span>
          </div>

          {sentinel && sentinel.diagnostics.length > 0 ? (
            <div className="settings-stack" style={{ marginTop: 10 }} data-testid="sentinel-diags-list">
              {sentinel.diagnostics.slice(0, 8).map((d, idx) => (
                <div key={`${d.file}-${d.line}-${idx}`} className="settings-doctor-row">
                  <div>
                    <div className="settings-doctor-name">
                      <AlertTriangle size={12} style={{ color: "var(--status-warn)", marginRight: 5 }} />
                      {d.file ? `${d.file}:${d.line}` : d.level.toUpperCase()}
                    </div>
                    <div className="settings-doctor-detail mono">{d.message}</div>
                  </div>
                  <button
                    type="button"
                    className="hud-btn"
                    onClick={() =>
                      void handleCreateMission(`Fix compiler ${d.level} at ${d.file}:${d.line}: ${d.message}`)
                    }
                  >
                    Fix in Mission
                  </button>
                </div>
              ))}
            </div>
          ) : (
            <div className="settings-doctor-detail" style={{ marginTop: 8 }}>
              No compiler errors staged. Run Cargo Check or enable auto-check on dirty worktrees.
            </div>
          )}
        </section>

        {/* Launch New Mission Card */}
        <section className="settings-card" data-testid="mission-composer-card">
          <div className="settings-card-head">
            <div>
              <h2 className="settings-card-title">Launch Autonomous Mission</h2>
              <p className="settings-card-desc">
                Decomposes complex work into typed DAG steps inside an isolated git worktree with verifier gates.
              </p>
            </div>
          </div>
          <div className="settings-inline-row" style={{ gap: 8, marginTop: 8 }}>
            <input
              className="settings-input"
              data-testid="mission-goal-input"
              value={goalInput}
              onChange={(e) => setGoalInput(e.target.value)}
              placeholder="Describe an engineering goal (e.g. Add unit tests for rate limiter and run cargo test)…"
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  void handleCreateMission();
                }
              }}
            />
            <label style={{ display: "inline-flex", alignItems: "center", gap: 5, fontSize: 12, whiteSpace: "nowrap" }}>
              <input
                type="checkbox"
                checked={requireApproval}
                onChange={(e) => setRequireApproval(e.target.checked)}
              />
              <ShieldCheck size={12} /> Require Approval
            </label>
            <button
              type="button"
              className="hud-btn primary"
              data-testid="mission-launch-btn"
              disabled={creating || !goalInput.trim()}
              onClick={() => void handleCreateMission()}
            >
              <Plus size={13} /> {creating ? "Launching…" : "Launch Mission"}
            </button>
          </div>
        </section>

        {/* Durable Missions Ledger */}
        <section className="settings-card" data-testid="missions-list-card">
          <div className="settings-card-head">
            <h2 className="settings-card-title">Durable Missions ({missions.length})</h2>
          </div>
          {missions.length === 0 ? (
            <div className="settings-doctor-detail" data-testid="missions-empty">
              No missions recorded yet. Enter an engineering goal above to launch a worktree-isolated DAG mission.
            </div>
          ) : (
            <div className="settings-stack" data-testid="missions-list">
              {missions.slice(0, 20).map((m) => {
                const st = (m.status || "").toLowerCase();
                const tone =
                  st === "completed" || st === "succeeded" || st === "done"
                    ? "ok"
                    : st === "failed" || st === "error"
                      ? "err"
                      : "warn";
                const canApprove = st === "awaiting_approval" || st === "pending_approval";
                const canCancel = canApprove || st === "running" || st === "queued" || st === "in_progress";
                return (
                  <div key={m.id} className="settings-doctor-row" data-testid={`mission-row-${m.id}`}>
                    <div style={{ minWidth: 0, flex: 1 }}>
                      <div className="settings-doctor-name">
                        {tone === "ok" ? (
                          <CheckCircle2 size={13} style={{ color: "var(--status-ok)", marginRight: 5 }} />
                        ) : tone === "err" ? (
                          <XCircle size={13} style={{ color: "var(--status-err)", marginRight: 5 }} />
                        ) : (
                          <Play size={13} style={{ color: "var(--accent)", marginRight: 5 }} />
                        )}
                        {m.goal}
                      </div>
                      <div className="settings-doctor-detail mono">
                        {m.id.slice(0, 8)} · {formatMissionStatus(m.status)}
                        {m.steps ? ` · ${m.steps.length} steps` : ""}
                        {m.error ? ` · ${m.error.slice(0, 120)}` : ""}
                      </div>
                    </div>
                    <div className="settings-inline-row">
                      <span className={`settings-status-pill ${tone}`}>
                        {formatMissionStatus(m.status)}
                      </span>
                      {canApprove ? (
                        <button
                          type="button"
                          className="hud-btn primary"
                          data-testid={`mission-approve-${m.id}`}
                          onClick={() => void handleMissionAction(m.id, "approve")}
                        >
                          <Check size={12} /> Approve
                        </button>
                      ) : null}
                      {canCancel ? (
                        <button
                          type="button"
                          className="hud-btn"
                          data-testid={`mission-cancel-${m.id}`}
                          onClick={() => void handleMissionAction(m.id, "cancel")}
                        >
                          Cancel
                        </button>
                      ) : null}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </section>
      </div>
    </div>
  );
}

