//! Durable multi-step Mission/DAG store & closed-loop worktree engineering runtime.
//!
//! Persists missions, up to 50 sequential steps, and verification/diff artifacts
//! in SQLite WAL (`data/missions.sqlite`) so missions survive service restarts and
//! accumulate verified edits across steps inside one persistent git worktree.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::ButtersauceEvent;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::{info, warn};
use uuid::Uuid;

use crate::config::SharedConfig;
use crate::context::SharedSnapshot;
use crate::hive::config::ModelsConfig;
use crate::llm::pool::estimate_cost_usd;
use crate::llm::{ProviderPool, Tier};

const DEFAULT_MAX_STEPS: usize = 30;
const HARD_MAX_STEPS: usize = 50;
const MAX_REPAIR_ATTEMPTS: u32 = 3;
const MAX_ACTIVE_MISSIONS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissionStatus {
    Queued,
    Planning,
    Running,
    WaitingApproval,
    ReadyToMerge,
    Completed,
    Failed,
    Cancelled,
}

impl MissionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Planning => "planning",
            Self::Running => "running",
            Self::WaitingApproval => "waiting_approval",
            Self::ReadyToMerge => "ready_to_merge",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "planning" => Self::Planning,
            "running" => Self::Running,
            "waiting_approval" => Self::WaitingApproval,
            "ready_to_merge" => Self::ReadyToMerge,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" | "canceled" => Self::Cancelled,
            _ => Self::Queued,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Inspect,
    EditFile,
    Command,
    Verify,
    Approve,
}

impl StepKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inspect => "inspect",
            Self::EditFile => "edit_file",
            Self::Command => "command",
            Self::Verify => "verify",
            Self::Approve => "approve",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "edit" | "edit_file" | "patch" => Self::EditFile,
            "verify" | "test" | "check" => Self::Verify,
            "approve" | "approval" => Self::Approve,
            "inspect" | "read" => Self::Inspect,
            _ => Self::Command,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    Running,
    Passed,
    Failed,
    Skipped,
}

impl StepStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "passed" => Self::Passed,
            "failed" => Self::Failed,
            "skipped" => Self::Skipped,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionRecord {
    pub id: String,
    pub goal: String,
    pub status: MissionStatus,
    pub worktree_path: Option<String>,
    pub branch: Option<String>,
    pub repo_path: String,
    pub max_steps: usize,
    pub current_step: usize,
    pub total_cost_usd: f64,
    pub approval_required: bool,
    pub approved: bool,
    pub summary: String,
    pub error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionStepRecord {
    pub id: i64,
    pub mission_id: String,
    pub seq: usize,
    pub kind: StepKind,
    pub title: String,
    pub spec_json: Value,
    pub status: StepStatus,
    pub attempts: u32,
    pub stdout: String,
    pub stderr: String,
    pub error: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionArtifactRecord {
    pub id: i64,
    pub mission_id: String,
    pub step_seq: usize,
    pub kind: String,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionDetail {
    pub mission: MissionRecord,
    pub steps: Vec<MissionStepRecord>,
    pub artifacts: Vec<MissionArtifactRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedStep {
    pub kind: StepKind,
    pub title: String,
    pub spec: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditFileSpec {
    pub path: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub replacement: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
}

pub struct MissionStore {
    conn: Mutex<Connection>,
}

fn now_iso() -> String {
    jiff::Timestamp::now().to_string()
}

fn clip(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

impl MissionStore {
    pub fn default_path() -> PathBuf {
        crate::config::default_repo_dir().join("data/missions.sqlite")
    }

    pub fn global() -> Option<&'static Arc<Self>> {
        static STORE: OnceLock<Option<Arc<MissionStore>>> = OnceLock::new();
        STORE
            .get_or_init(|| match Self::open(&Self::default_path()) {
                Ok(s) => Some(s),
                Err(err) => {
                    warn!(%err, "failed to open missions.sqlite");
                    None
                }
            })
            .as_ref()
    }

    pub fn open(path: &Path) -> Result<Arc<Self>, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create missions dir {}: {e}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .map_err(|e| format!("open missions db {}: {e}", path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS missions (
                 id TEXT PRIMARY KEY,
                 goal TEXT NOT NULL,
                 status TEXT NOT NULL,
                 worktree_path TEXT,
                 branch TEXT,
                 repo_path TEXT NOT NULL,
                 max_steps INTEGER NOT NULL,
                 current_step INTEGER NOT NULL,
                 total_cost_usd REAL NOT NULL,
                 approval_required INTEGER NOT NULL,
                 approved INTEGER NOT NULL,
                 summary TEXT NOT NULL,
                 error TEXT,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS mission_steps (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 mission_id TEXT NOT NULL,
                 seq INTEGER NOT NULL,
                 kind TEXT NOT NULL,
                 title TEXT NOT NULL,
                 spec_json TEXT NOT NULL,
                 status TEXT NOT NULL,
                 attempts INTEGER NOT NULL,
                 stdout TEXT NOT NULL,
                 stderr TEXT NOT NULL,
                 error TEXT,
                 updated_at TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_mission_steps_mid ON mission_steps(mission_id, seq);
             CREATE TABLE IF NOT EXISTS mission_artifacts (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 mission_id TEXT NOT NULL,
                 step_seq INTEGER NOT NULL,
                 kind TEXT NOT NULL,
                 content TEXT NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_mission_artifacts_mid ON mission_artifacts(mission_id, id);",
        )
        .map_err(|e| format!("init missions schema: {e}"))?;
        Ok(Arc::new(Self {
            conn: Mutex::new(conn),
        }))
    }

    pub fn create_mission(
        &self,
        goal: &str,
        repo_path: &Path,
        max_steps: usize,
        approval_required: bool,
    ) -> Result<MissionRecord, String> {
        let trimmed = goal.trim();
        if trimmed.is_empty() {
            return Err("mission goal cannot be empty".into());
        }
        let capped_steps = if max_steps == 0 {
            DEFAULT_MAX_STEPS
        } else {
            max_steps.clamp(1, HARD_MAX_STEPS)
        };
        let id = Uuid::new_v4().to_string();
        let now = now_iso();
        let repo_s = repo_path.display().to_string();
        let rec = MissionRecord {
            id: id.clone(),
            goal: trimmed.to_string(),
            status: MissionStatus::Queued,
            worktree_path: None,
            branch: None,
            repo_path: repo_s.clone(),
            max_steps: capped_steps,
            current_step: 0,
            total_cost_usd: 0.0,
            approval_required,
            approved: !approval_required,
            summary: String::new(),
            error: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("missions mutex poisoned: {e}"))?;
        conn.execute(
            "INSERT INTO missions (
                id, goal, status, worktree_path, branch, repo_path,
                max_steps, current_step, total_cost_usd, approval_required,
                approved, summary, error, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                rec.id,
                rec.goal,
                rec.status.as_str(),
                rec.worktree_path,
                rec.branch,
                rec.repo_path,
                rec.max_steps as i64,
                rec.current_step as i64,
                rec.total_cost_usd,
                i32::from(rec.approval_required),
                i32::from(rec.approved),
                rec.summary,
                rec.error,
                rec.created_at,
                rec.updated_at,
            ],
        )
        .map_err(|e| format!("insert mission: {e}"))?;
        Ok(rec)
    }

    fn map_mission_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MissionRecord> {
        let status_raw: String = row.get(2)?;
        Ok(MissionRecord {
            id: row.get(0)?,
            goal: row.get(1)?,
            status: MissionStatus::parse(&status_raw),
            worktree_path: row.get(3)?,
            branch: row.get(4)?,
            repo_path: row.get(5)?,
            max_steps: row.get::<_, i64>(6)?.max(1) as usize,
            current_step: row.get::<_, i64>(7)?.max(0) as usize,
            total_cost_usd: row.get(8)?,
            approval_required: row.get::<_, i32>(9)? != 0,
            approved: row.get::<_, i32>(10)? != 0,
            summary: row.get(11)?,
            error: row.get(12)?,
            created_at: row.get(13)?,
            updated_at: row.get(14)?,
        })
    }

    pub fn get_mission(&self, id: &str) -> Result<Option<MissionDetail>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("missions mutex poisoned: {e}"))?;
        let mission = conn
            .query_row(
                "SELECT id, goal, status, worktree_path, branch, repo_path,
                        max_steps, current_step, total_cost_usd, approval_required,
                        approved, summary, error, created_at, updated_at
                 FROM missions WHERE id = ?1",
                params![id],
                Self::map_mission_row,
            )
            .optional()
            .map_err(|e| format!("query mission: {e}"))?;
        let Some(mission) = mission else {
            return Ok(None);
        };

        let mut step_stmt = conn
            .prepare(
                "SELECT id, mission_id, seq, kind, title, spec_json, status,
                        attempts, stdout, stderr, error, updated_at
                 FROM mission_steps WHERE mission_id = ?1 ORDER BY seq ASC",
            )
            .map_err(|e| format!("prepare steps: {e}"))?;
        let step_rows = step_stmt
            .query_map(params![id], |row| {
                let kind_raw: String = row.get(3)?;
                let spec_raw: String = row.get(5)?;
                let status_raw: String = row.get(6)?;
                Ok(MissionStepRecord {
                    id: row.get(0)?,
                    mission_id: row.get(1)?,
                    seq: row.get::<_, i64>(2)?.max(0) as usize,
                    kind: StepKind::parse(&kind_raw),
                    title: row.get(4)?,
                    spec_json: serde_json::from_str(&spec_raw).unwrap_or_else(|_| json!({})),
                    status: StepStatus::parse(&status_raw),
                    attempts: row.get::<_, i64>(7)?.max(0) as u32,
                    stdout: row.get(8)?,
                    stderr: row.get(9)?,
                    error: row.get(10)?,
                    updated_at: row.get(11)?,
                })
            })
            .map_err(|e| format!("query steps: {e}"))?;
        let mut steps = Vec::new();
        for s in step_rows {
            steps.push(s.map_err(|e| format!("read step row: {e}"))?);
        }

        let mut art_stmt = conn
            .prepare(
                "SELECT id, mission_id, step_seq, kind, content, created_at
                 FROM mission_artifacts WHERE mission_id = ?1 ORDER BY id ASC LIMIT 200",
            )
            .map_err(|e| format!("prepare artifacts: {e}"))?;
        let art_rows = art_stmt
            .query_map(params![id], |row| {
                Ok(MissionArtifactRecord {
                    id: row.get(0)?,
                    mission_id: row.get(1)?,
                    step_seq: row.get::<_, i64>(2)?.max(0) as usize,
                    kind: row.get(3)?,
                    content: row.get(4)?,
                    created_at: row.get(5)?,
                })
            })
            .map_err(|e| format!("query artifacts: {e}"))?;
        let mut artifacts = Vec::new();
        for a in art_rows {
            artifacts.push(a.map_err(|e| format!("read artifact row: {e}"))?);
        }

        Ok(Some(MissionDetail {
            mission,
            steps,
            artifacts,
        }))
    }

    pub fn list_missions(&self, limit: usize) -> Result<Vec<MissionRecord>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("missions mutex poisoned: {e}"))?;
        let mut stmt = conn
            .prepare(
                "SELECT id, goal, status, worktree_path, branch, repo_path,
                        max_steps, current_step, total_cost_usd, approval_required,
                        approved, summary, error, created_at, updated_at
                 FROM missions ORDER BY created_at DESC LIMIT ?1",
            )
            .map_err(|e| format!("prepare list_missions: {e}"))?;
        let rows = stmt
            .query_map(params![limit.clamp(1, 200) as i64], Self::map_mission_row)
            .map_err(|e| format!("query list_missions: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("read mission row: {e}"))?);
        }
        Ok(out)
    }

    pub fn list_resumable(&self) -> Result<Vec<MissionRecord>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("missions mutex poisoned: {e}"))?;
        let mut stmt = conn
            .prepare(
                "SELECT id, goal, status, worktree_path, branch, repo_path,
                        max_steps, current_step, total_cost_usd, approval_required,
                        approved, summary, error, created_at, updated_at
                 FROM missions WHERE status IN ('queued', 'planning', 'running')
                 ORDER BY created_at ASC LIMIT 20",
            )
            .map_err(|e| format!("prepare list_resumable: {e}"))?;
        let rows = stmt
            .query_map([], Self::map_mission_row)
            .map_err(|e| format!("query list_resumable: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("read resumable mission row: {e}"))?);
        }
        Ok(out)
    }

    pub fn set_status(
        &self,
        id: &str,
        status: MissionStatus,
        current_step: Option<usize>,
        worktree_branch: Option<(&str, &str)>,
        summary: Option<&str>,
        error: Option<&str>,
    ) -> Result<(), String> {
        let (worktree_path, branch) = match worktree_branch {
            Some((wt, br)) => (Some(wt), Some(br)),
            None => (None, None),
        };
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("missions mutex poisoned: {e}"))?;
        let now = now_iso();
        conn.execute(
            "UPDATE missions SET
                status = ?2,
                current_step = COALESCE(?3, current_step),
                worktree_path = COALESCE(?4, worktree_path),
                branch = COALESCE(?5, branch),
                summary = COALESCE(?6, summary),
                error = COALESCE(?7, error),
                updated_at = ?8
             WHERE id = ?1",
            params![
                id,
                status.as_str(),
                current_step.map(|s| s as i64),
                worktree_path,
                branch,
                summary,
                error,
                now,
            ],
        )
        .map_err(|e| format!("update mission status: {e}"))?;
        Ok(())
    }

    pub fn add_cost(&self, id: &str, delta_cost_usd: f64) -> Result<(), String> {
        if delta_cost_usd <= 0.0 || !delta_cost_usd.is_finite() {
            return Ok(());
        }
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("missions mutex poisoned: {e}"))?;
        conn.execute(
            "UPDATE missions SET total_cost_usd = total_cost_usd + ?2, updated_at = ?3 WHERE id = ?1",
            params![id, delta_cost_usd, now_iso()],
        )
        .map_err(|e| format!("add mission cost: {e}"))?;
        Ok(())
    }

    pub fn replace_steps(
        &self,
        mission_id: &str,
        steps: &[PlannedStep],
    ) -> Result<Vec<MissionStepRecord>, String> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| format!("missions mutex poisoned: {e}"))?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin replace_steps tx: {e}"))?;
        tx.execute(
            "DELETE FROM mission_steps WHERE mission_id = ?1",
            params![mission_id],
        )
        .map_err(|e| format!("clear mission_steps: {e}"))?;
        let now = now_iso();
        for (idx, step) in steps.iter().enumerate() {
            let spec_str = serde_json::to_string(&step.spec).unwrap_or_else(|_| "{}".into());
            tx.execute(
                "INSERT INTO mission_steps (
                    mission_id, seq, kind, title, spec_json, status,
                    attempts, stdout, stderr, error, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'pending', 0, '', '', NULL, ?6)",
                params![
                    mission_id,
                    (idx + 1) as i64,
                    step.kind.as_str(),
                    clip(&step.title, 200),
                    spec_str,
                    now,
                ],
            )
            .map_err(|e| format!("insert mission step: {e}"))?;
        }
        tx.commit()
            .map_err(|e| format!("commit replace_steps tx: {e}"))?;
        drop(conn);
        self.get_mission(mission_id)?
            .map(|d| d.steps)
            .ok_or_else(|| "mission vanished after replace_steps".into())
    }

    pub fn update_step(
        &self,
        step_id: i64,
        status: StepStatus,
        attempts: u32,
        spec_json: Option<&Value>,
        streams: (&str, &str),
        error: Option<&str>,
    ) -> Result<(), String> {
        let (stdout, stderr) = streams;
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("missions mutex poisoned: {e}"))?;
        let spec_str = spec_json.map(|v| v.to_string());
        conn.execute(
            "UPDATE mission_steps SET
                status = ?2,
                attempts = ?3,
                spec_json = COALESCE(?4, spec_json),
                stdout = ?5,
                stderr = ?6,
                error = ?7,
                updated_at = ?8
             WHERE id = ?1",
            params![
                step_id,
                status.as_str(),
                i64::from(attempts),
                spec_str,
                clip(stdout, 8000),
                clip(stderr, 8000),
                error.map(|e| clip(e, 2000)),
                now_iso(),
            ],
        )
        .map_err(|e| format!("update mission step: {e}"))?;
        Ok(())
    }

    pub fn add_artifact(
        &self,
        mission_id: &str,
        step_seq: usize,
        kind: &str,
        content: &str,
    ) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("missions mutex poisoned: {e}"))?;
        conn.execute(
            "INSERT INTO mission_artifacts (mission_id, step_seq, kind, content, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                mission_id,
                step_seq as i64,
                clip(kind, 64),
                clip(content, 24000),
                now_iso(),
            ],
        )
        .map_err(|e| format!("insert mission artifact: {e}"))?;
        Ok(())
    }

    pub fn approve_mission(&self, id: &str) -> Result<bool, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("missions mutex poisoned: {e}"))?;
        let current: Option<String> = conn
            .query_row(
                "SELECT status FROM missions WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("lookup mission for approval: {e}"))?;
        let Some(status_raw) = current else {
            return Ok(false);
        };
        let status = MissionStatus::parse(&status_raw);
        let next_status = match status {
            MissionStatus::WaitingApproval => MissionStatus::Running,
            other => other,
        };
        conn.execute(
            "UPDATE missions SET approved = 1, status = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, next_status.as_str(), now_iso()],
        )
        .map_err(|e| format!("approve mission: {e}"))?;
        Ok(true)
    }

    pub fn cancel_mission(&self, id: &str) -> Result<bool, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("missions mutex poisoned: {e}"))?;
        let n = conn
            .execute(
                "UPDATE missions SET status = 'cancelled', updated_at = ?2
                 WHERE id = ?1 AND status != 'completed'",
                params![id, now_iso()],
            )
            .map_err(|e| format!("cancel mission: {e}"))?;
        Ok(n > 0)
    }
}

pub fn resolve_bounded_worktree_path(
    worktree_root: &Path,
    rel_path: &str,
) -> Result<PathBuf, String> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty() {
        return Err("empty relative path".into());
    }
    let rel = Path::new(trimmed);
    if rel.is_absolute() {
        return Err(format!(
            "absolute path forbidden inside worktree: {trimmed}"
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("..")
        || lower == ".git"
        || lower.starts_with(".git/")
        || lower.contains("/.git/")
        || lower == ".env"
        || lower.ends_with("/.env")
        || lower.contains(".env.")
        || lower.contains(".ssh")
        || lower.contains("id_rsa")
        || lower.contains("id_ed25519")
    {
        return Err(format!("protected or traversing path forbidden: {trimmed}"));
    }
    for comp in rel.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("path escapes worktree bounds: {trimmed}"));
            }
        }
    }
    let canon_root = std::fs::canonicalize(worktree_root)
        .map_err(|e| format!("canonicalize worktree root: {e}"))?;
    let candidate = canon_root.join(rel);
    if candidate.exists() {
        let canon_target = std::fs::canonicalize(&candidate)
            .map_err(|e| format!("canonicalize target {trimmed}: {e}"))?;
        if !canon_target.starts_with(&canon_root) {
            return Err(format!("symlink escapes worktree bounds: {trimmed}"));
        }
        return Ok(canon_target);
    }
    if let Some(parent) = candidate.parent() {
        if parent.exists() {
            let canon_parent = std::fs::canonicalize(parent)
                .map_err(|e| format!("canonicalize parent for {trimmed}: {e}"))?;
            if !canon_parent.starts_with(&canon_root) {
                return Err(format!("parent symlink escapes worktree bounds: {trimmed}"));
            }
        }
    }
    Ok(candidate)
}

/// Reject command arguments that escape the mission worktree or point into the live repo.
pub fn reject_out_of_worktree_args(
    argv: &[String],
    wt_path: &Path,
    repo_path: &Path,
) -> Result<(), String> {
    let canon_wt = std::fs::canonicalize(wt_path).unwrap_or_else(|_| wt_path.to_path_buf());
    let canon_repo = std::fs::canonicalize(repo_path).unwrap_or_else(|_| repo_path.to_path_buf());
    for raw in argv.iter().skip(1) {
        let candidate = if let Some((_, rhs)) = raw.split_once('=') {
            rhs.trim()
        } else if raw.starts_with('-') {
            continue;
        } else {
            raw.trim()
        };
        if candidate.is_empty() {
            continue;
        }
        let p = Path::new(candidate);
        if p.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(format!("command argument escapes worktree via '..': {raw}"));
        }
        if p.is_absolute() {
            let resolved = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            if resolved.starts_with(&canon_repo) && !resolved.starts_with(&canon_wt) {
                return Err(format!(
                    "command argument points into main repo outside worktree: {raw}"
                ));
            }
        }
    }
    Ok(())
}

pub fn has_nonempty_worktree_diff(diff_stdout: &str, porcelain_stdout: &str) -> bool {
    !diff_stdout.trim().is_empty() || !porcelain_stdout.trim().is_empty()
}

pub fn apply_edit_in_worktree(worktree_root: &Path, spec: &EditFileSpec) -> Result<String, String> {
    let target_path = resolve_bounded_worktree_path(worktree_root, &spec.path)?;
    if let Some(parent) = target_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create parent dirs for {}: {e}", spec.path))?;
    }
    if spec.mode.as_deref() == Some("append") {
        if let Some(content) = spec.content.as_deref() {
            let mut updated = if target_path.exists() {
                std::fs::read_to_string(&target_path)
                    .map_err(|e| format!("read {} for append: {e}", spec.path))?
            } else {
                String::new()
            };
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(content);
            std::fs::write(&target_path, updated)
                .map_err(|e| format!("append {}: {e}", spec.path))?;
            return Ok(format!("appended {} bytes to {}", content.len(), spec.path));
        }
    }
    if let (Some(needle), Some(repl)) = (&spec.target, &spec.replacement) {
        let existing = std::fs::read_to_string(&target_path)
            .map_err(|e| format!("read {} for patch replace: {e}", spec.path))?;
        if needle.trim().is_empty() {
            let mut updated = existing;
            if !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(repl);
            std::fs::write(&target_path, updated)
                .map_err(|e| format!("write appended {}: {e}", spec.path))?;
            return Ok(format!("appended {} (+{} bytes)", spec.path, repl.len()));
        }
        let count = existing.matches(needle.as_str()).count();
        if count == 0 {
            match find_unique_normalized_line_span(&existing, needle) {
                Ok(Some((start, end))) => {
                    let mut updated = String::with_capacity(existing.len() + repl.len());
                    updated.push_str(&existing[..start]);
                    updated.push_str(repl);
                    updated.push_str(&existing[end..]);
                    std::fs::write(&target_path, updated)
                        .map_err(|e| format!("write normalized-patched {}: {e}", spec.path))?;
                    return Ok(format!(
                        "patched {} via normalized whitespace (-{} +{} bytes)",
                        spec.path,
                        end - start,
                        repl.len()
                    ));
                }
                Err(ambig) => {
                    return Err(format!(
                        "patch target snippet matched {ambig} times after whitespace normalization in {} (must be unique)",
                        spec.path
                    ));
                }
                Ok(None) => {
                    let line_count = existing.lines().count();
                    return Err(format!(
                        "patch target snippet not found in {} (file has {line_count} lines; re-read target region before editing)",
                        spec.path
                    ));
                }
            }
        }
        if count > 1 {
            return Err(format!(
                "patch target snippet matched {count} times in {} (must be unique)",
                spec.path
            ));
        }
        let updated = existing.replacen(needle.as_str(), repl, 1);
        std::fs::write(&target_path, updated)
            .map_err(|e| format!("write patched {}: {e}", spec.path))?;
        return Ok(format!(
            "patched {} (-{} +{} bytes)",
            spec.path,
            needle.len(),
            repl.len()
        ));
    }
    let content = spec
        .content
        .as_deref()
        .ok_or_else(|| "edit_file requires either target+replacement or content".to_string())?;
    if spec.mode.as_deref() == Some("append") && target_path.exists() {
        let mut prev = std::fs::read_to_string(&target_path)
            .map_err(|e| format!("read {} for append: {e}", spec.path))?;
        prev.push_str(content);
        std::fs::write(&target_path, prev).map_err(|e| format!("append {}: {e}", spec.path))?;
        return Ok(format!("appended {} bytes to {}", content.len(), spec.path));
    }
    std::fs::write(&target_path, content).map_err(|e| format!("write {}: {e}", spec.path))?;
    Ok(format!("wrote {} bytes to {}", content.len(), spec.path))
}

fn validate_argv_slice(argv: &[String]) -> Result<(), String> {
    if argv.is_empty() {
        return Err("empty command argv".into());
    }
    let bin = argv[0].trim();
    if bin.is_empty() {
        return Err("empty command binary".into());
    }
    let base = Path::new(bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(bin);
    if matches!(base, "true" | "echo" | ":") && argv.len() <= 2 {
        return Err("no-op placeholder command rejected".into());
    }
    buttersauce_sandbox::validate_argv(bin, &argv[1..])
}

pub fn extract_argv_from_spec(spec: &Value) -> Result<Vec<String>, String> {
    if let Some(arr) = spec.get("argv").and_then(|v| v.as_array()) {
        let argv: Vec<String> = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::trim))
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        validate_argv_slice(&argv)?;
        return Ok(argv);
    }
    if let Some(cmd) = spec.get("command").and_then(|v| v.as_str()) {
        let argv: Vec<String> = cmd.split_whitespace().map(str::to_string).collect();
        validate_argv_slice(&argv)?;
        return Ok(argv);
    }
    Err("step spec missing `argv` array or `command` string".into())
}

pub fn parse_mission_plan(raw_text: &str, max_steps: usize) -> Result<Vec<PlannedStep>, String> {
    let cleaned = raw_text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let parsed: Value =
        serde_json::from_str(cleaned).map_err(|e| format!("invalid mission plan JSON: {e}"))?;
    let arr = parsed
        .get("steps")
        .or_else(|| parsed.get("nodes"))
        .and_then(|v| v.as_array())
        .or_else(|| parsed.as_array())
        .ok_or_else(|| "mission plan JSON must contain a `steps` array".to_string())?;
    if arr.is_empty() {
        return Err("mission plan contains zero steps".into());
    }

    let cap = max_steps.clamp(1, HARD_MAX_STEPS);
    let mut steps = Vec::new();
    for item in arr.iter().take(cap) {
        let kind_str = item
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("command");
        let kind = StepKind::parse(kind_str);
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("mission step")
            .trim()
            .to_string();
        let spec = item.get("spec").cloned().unwrap_or_else(|| {
            let mut m = serde_json::Map::new();
            for key in [
                "argv",
                "command",
                "path",
                "target",
                "replacement",
                "content",
                "mode",
            ] {
                if let Some(v) = item.get(key) {
                    m.insert(key.to_string(), v.clone());
                }
            }
            Value::Object(m)
        });
        match kind {
            StepKind::Inspect | StepKind::Command | StepKind::Verify => {
                extract_argv_slice_for_plan(&spec)?;
            }
            StepKind::EditFile => {
                let edit: EditFileSpec = serde_json::from_value(spec.clone())
                    .map_err(|e| format!("invalid edit_file spec for `{title}`: {e}"))?;
                if edit.path.trim().is_empty() {
                    return Err(format!("edit_file step `{title}` missing path"));
                }
            }
            StepKind::Approve => {}
        }
        steps.push(PlannedStep { kind, title, spec });
    }
    Ok(steps)
}

fn extract_argv_slice_for_plan(spec: &Value) -> Result<(), String> {
    extract_argv_from_spec(spec).map(|_| ())
}

async fn git_stdout_checked(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let out = buttersauce_sandbox::run_async_in("git", args, Some(cwd)).await?;
    if !out.success {
        let detail = if out.stderr.trim().is_empty() {
            clip(&out.stdout, 400)
        } else {
            clip(&out.stderr, 400)
        };
        return Err(format!(
            "git {} in {} exited {}: {}",
            args.join(" "),
            cwd.display(),
            out.code,
            detail
        ));
    }
    Ok(out.stdout)
}

#[must_use]
fn persist_status(
    store: &MissionStore,
    mission_id: &str,
    status: MissionStatus,
    current_step: Option<usize>,
    worktree: Option<(&str, &str)>,
    summary: Option<&str>,
    error: Option<&str>,
) -> bool {
    match store.set_status(mission_id, status, current_step, worktree, summary, error) {
        Ok(()) => true,
        Err(db_err) => {
            tracing::error!(
                %mission_id,
                status = status.as_str(),
                %db_err,
                "failed persisting mission status"
            );
            false
        }
    }
}

async fn fail_mission(
    store: &MissionStore,
    bb: &Blackboard,
    mission_id: &str,
    current_step: Option<usize>,
    worktree: Option<(&str, &str)>,
    summary: &str,
    error: Option<&str>,
) {
    if !persist_status(
        store,
        mission_id,
        MissionStatus::Failed,
        current_step,
        worktree,
        Some(summary),
        error,
    ) {
        bb.emit(ButtersauceEvent::job(
            mission_id,
            "mission",
            "db_persist_failed",
            Some(json!({ "summary": summary, "error": error })),
        ))
        .await;
    }
}

#[must_use]
fn persist_step(
    store: &MissionStore,
    step_ref: (&str, i64),
    status: StepStatus,
    attempts: u32,
    spec_json: Option<&Value>,
    output: (&str, &str),
    error: Option<&str>,
) -> bool {
    let (mission_id, step_id) = step_ref;
    match store.update_step(step_id, status, attempts, spec_json, output, error) {
        Ok(()) => true,
        Err(db_err) => {
            tracing::error!(
                %mission_id,
                step_id,
                status = status.as_str(),
                attempts,
                %db_err,
                "failed persisting mission step"
            );
            false
        }
    }
}

fn persist_artifact(
    store: &MissionStore,
    mission_id: &str,
    step_seq: usize,
    kind: &str,
    content: &str,
) {
    if let Err(db_err) = store.add_artifact(mission_id, step_seq, kind, content) {
        warn!(%mission_id, step_seq, kind, %db_err, "failed persisting mission artifact");
    }
}

fn persist_cost(store: &MissionStore, mission_id: &str, cost_usd: f64, stage: &str) {
    if let Err(db_err) = store.add_cost(mission_id, cost_usd) {
        warn!(%mission_id, stage, cost_usd, %db_err, "failed persisting mission cost");
    }
}

pub fn mission_worktree_path(mission_id: &str) -> PathBuf {
    let short: String = mission_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(16)
        .collect();
    PathBuf::from(format!("/tmp/buttersauce-wt-mission-{short}"))
}

fn mission_cargo_target_dir(repo_path: &Path) -> String {
    repo_path.join("target-missions").display().to_string()
}

fn format_head_tail_context(contents: &str) -> String {
    if contents.len() <= 3200 {
        return contents.to_string();
    }
    let head: String = contents.chars().take(1200).collect();
    let total_chars = contents.chars().count();
    let tail: String = contents
        .chars()
        .skip(total_chars.saturating_sub(2000))
        .collect();
    format!("{head}\n\n... [middle omitted] ...\n\n{tail}")
}

async fn tmp_free_mb() -> Option<u64> {
    let out = buttersauce_sandbox::run_async_in("df", &["-Pm", "/tmp"], None)
        .await
        .ok()?;
    if !out.success {
        return None;
    }
    let line = out.stdout.lines().nth(1)?;
    line.split_whitespace().nth(3)?.parse::<u64>().ok()
}

async fn cleanup_mission_worktree(repo_path: &Path, wt_path: &Path) {
    let wt_s = wt_path.display().to_string();
    match buttersauce_sandbox::run_async_in(
        "git",
        &["worktree", "remove", "--force", &wt_s],
        Some(repo_path),
    )
    .await
    {
        Ok(out) if !out.success && wt_path.exists() => {
            warn!(worktree = %wt_s, code = out.code, stderr = %clip(&out.stderr, 200), "git worktree remove failed");
        }
        Err(err) => warn!(worktree = %wt_s, %err, "git worktree remove spawn failed"),
        _ => {}
    }
    if wt_path.exists() {
        if let Err(err) = std::fs::remove_dir_all(wt_path) {
            warn!(worktree = %wt_s, %err, "failed removing leftover mission worktree directory");
        }
    }
    match buttersauce_sandbox::run_async_in("git", &["worktree", "prune"], Some(repo_path)).await {
        Ok(out) if !out.success => {
            warn!(repo = %repo_path.display(), code = out.code, stderr = %clip(&out.stderr, 200), "git worktree prune failed");
        }
        Err(err) => warn!(repo = %repo_path.display(), %err, "git worktree prune spawn failed"),
        _ => {}
    }
}

async fn startup_sweep_worktrees(repo_path: &Path) {
    let Ok(entries) = std::fs::read_dir("/tmp") else {
        return;
    };
    let mut swept = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name
            .to_string_lossy()
            .starts_with("buttersauce-wt-mission-")
        {
            cleanup_mission_worktree(repo_path, &entry.path()).await;
            swept += 1;
        }
    }
    if swept > 0 {
        info!(
            swept,
            "startup worktree sweep removed stale mission worktrees"
        );
    }
}

async fn ensure_mission_worktree(
    repo_path: &Path,
    mission_id: &str,
) -> Result<(PathBuf, String), String> {
    let wt_path = mission_worktree_path(mission_id);
    let short: String = mission_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(16)
        .collect();
    let branch = format!("buttersauce/mission-{short}");
    if wt_path.exists() && wt_path.join(".git").exists() {
        return Ok((wt_path, branch));
    }
    if let Some(free_mb) = tmp_free_mb().await {
        if free_mb < 1024 {
            startup_sweep_worktrees(repo_path).await;
            if let Some(free_after) = tmp_free_mb().await {
                if free_after < 1024 {
                    return Err(format!(
                        "insufficient disk space on /tmp ({free_after} MiB free < 1024 MiB required)"
                    ));
                }
            }
        }
    }
    let path_s = wt_path.display().to_string();
    let add = buttersauce_sandbox::run_async_in(
        "git",
        &["worktree", "add", "-b", &branch, &path_s, "HEAD"],
        Some(repo_path),
    )
    .await?;
    if !add.success {
        let add_existing = buttersauce_sandbox::run_async_in(
            "git",
            &["worktree", "add", &path_s, &branch],
            Some(repo_path),
        )
        .await?;
        if !add_existing.success {
            return Err(format!(
                "create mission worktree failed: {}",
                add_existing.stderr
            ));
        }
    }
    Ok((wt_path, branch))
}

async fn plan_mission_steps(
    store: &MissionStore,
    pool: &ProviderPool,
    mission: &MissionRecord,
    wt_path: &Path,
    snap: &SharedSnapshot,
) -> Result<Vec<PlannedStep>, String> {
    let ctx = snap.read().await.prompt_block();
    let git_stat = match git_stdout_checked(wt_path, &["status", "--short"]).await {
        Ok(out) => out,
        Err(err) => {
            warn!(mission_id = %mission.id, %err, "worktree git status unavailable for planning context");
            String::new()
        }
    };
    let models_cfg = ModelsConfig::load(&ModelsConfig::default_path()).ok();

    let system = "You are BUTTERSAUCE's autonomous software engineering planner. Output valid raw JSON ONLY matching {\"steps\": [...]}. Every file creation, edit, or append MUST use kind \"edit_file\" (with \"mode\":\"append\" or exact \"target\"/\"replacement\" or \"content\"). NEVER use shell commands, sh -c, bash -c, redirection, echo >>, sed -i, or tee to edit files. Every command/verify/inspect step MUST provide an allowlisted typed `argv` array like [\"head\",\"-n\",\"40\",\"Cargo.toml\"] or [\"git\",\"diff\",\"notes.txt\"] or [\"cargo\",\"check\",\"--workspace\"]. For inspect steps, ALWAYS use `head`, `cat`, `ls`, or `git status`/`git diff` (NEVER use `rg -n \"\"` or patterns that exit 1 on 0 matches).";
    let prompt = format!(
        "{ctx}\n\nWorktree git status:\n{git_stat}\n\nDecompose this engineering goal into an ordered multi-step plan (up to {max} steps).\nGoal: {goal}\n\nAllowed step `kind` values:\n- \"inspect\": {{\"kind\":\"inspect\",\"title\":\"...\",\"spec\":{{\"argv\":[\"head\",\"-n\",\"40\",\"Cargo.toml\"]}}}}\n- \"edit_file\": {{\"kind\":\"edit_file\",\"title\":\"...\",\"spec\":{{\"path\":\"relative/file.rs\",\"target\":\"exact old snippet\",\"replacement\":\"exact new snippet\"}}}}\n- \"edit_file\" (append): {{\"kind\":\"edit_file\",\"title\":\"...\",\"spec\":{{\"path\":\"relative/notes.txt\",\"mode\":\"append\",\"content\":\"new line\\n\"}}}}\n- \"command\": {{\"kind\":\"command\",\"title\":\"...\",\"spec\":{{\"argv\":[\"git\",\"diff\",\"--stat\"]}}}}\n- \"verify\": {{\"kind\":\"verify\",\"title\":\"...\",\"spec\":{{\"argv\":[\"cargo\",\"test\",\"--workspace\",\"--lib\"]}}}}\n- \"approve\": {{\"kind\":\"approve\",\"title\":\"Human review gate before finalizing\",\"spec\":{{}}}}\n\nAlways include at least one `inspect` step before edits and a final `verify` step after edits. If the goal asks to create, edit, or append any file, emit `edit_file` steps directly (never `sh -c` or shell redirection). If the goal requests 20+ steps, expand into >=20 granular inspect, edit_file, git diff, cargo check, and cargo test steps (up to {max}).",
        max = mission.max_steps,
        goal = mission.goal,
    );

    let first = pool
        .chat(Tier::DeepReasoning, &prompt, Some(system), 4096, true)
        .await?;
    let cost = estimate_cost_usd(
        &first.model,
        first.prompt_tokens,
        first.completion_tokens,
        models_cfg.as_ref(),
    );
    persist_cost(store, &mission.id, cost, "plan");

    match parse_mission_plan(&first.text, mission.max_steps) {
        Ok(steps) => Ok(steps),
        Err(first_err) => {
            let repair_prompt = format!(
                "Your previous mission plan JSON failed validation:\n{first_err}\n\nOriginal output:\n{}\n\nFix it now. Use kind=\"edit_file\" (with path + target/replacement or mode=\"append\" + content) for ANY file write/append, and allowlisted typed argv arrays for inspect/command/verify. Never use sh -c or bash -c. Reply ONLY with valid JSON {{\"steps\":[...]}}.",
                clip(&first.text, 1800)
            );
            let retry = pool
                .chat(
                    Tier::DeepReasoning,
                    &repair_prompt,
                    Some(system),
                    2200,
                    true,
                )
                .await?;
            let retry_cost = estimate_cost_usd(
                &retry.model,
                retry.prompt_tokens,
                retry.completion_tokens,
                models_cfg.as_ref(),
            );
            persist_cost(store, &mission.id, retry_cost, "plan_repair");
            parse_mission_plan(&retry.text, mission.max_steps)
        }
    }
}

async fn generate_jit_edit_in_worktree(
    store: &MissionStore,
    pool: &ProviderPool,
    mission_id: &str,
    step: &MissionStepRecord,
    _wt_path: &Path,
    orig: &EditFileSpec,
    real_contents: &str,
) -> Result<EditFileSpec, String> {
    let models_cfg = ModelsConfig::load(&ModelsConfig::default_path()).ok();
    let system = "You generate exact just-in-time file edits inside a git worktree. Output ONLY valid JSON: {\"path\":\"rel/file\",\"mode\":\"replace\",\"target\":\"EXACT verbatim snippet from current file\",\"replacement\":\"new text\"}, OR {\"path\":\"rel/file\",\"mode\":\"append\",\"content\":\"text to append\"}, OR {\"path\":\"rel/file\",\"mode\":\"overwrite\",\"content\":\"full file contents\"}. Do NOT guess extra trailing blank lines in `target`. IMPORTANT: Do NOT create a duplicate `mod tests` if one already exists in the file; place new tests inside the existing `mod tests` or in a uniquely named `#[cfg(test)] mod <unique>_tests` module.";
    let escaped_target = serde_json::to_string(orig.target.as_deref().unwrap_or(""))
        .unwrap_or_else(|e| {
            warn!(%mission_id, %e, "failed JSON-escaping planned edit target");
            String::from("\"\"")
        });
    let escaped_contents = serde_json::to_string(&format_head_tail_context(real_contents))
        .unwrap_or_else(|e| {
            warn!(%mission_id, %e, "failed JSON-escaping current file contents");
            String::from("\"\"")
        });
    let prompt = format!(
        "Step #{}: {}\nPlanned edit path: {}\nPlanned mode: {:?}\nPlanned target (JSON-escaped):\n{}\nPlanned replacement/content:\n{}\n\nACTUAL CURRENT FILE CONTENTS (JSON-escaped exact string):\n{}\n\nGenerate a valid edit JSON matching the exact file contents above (prefer mode=\"append\" with \"content\" when simply appending lines).",
        step.seq,
        step.title,
        orig.path,
        orig.mode.as_deref().unwrap_or("replace"),
        escaped_target,
        clip(
            orig.content
                .as_deref()
                .or(orig.replacement.as_deref())
                .unwrap_or(""),
            600
        ),
        escaped_contents,
    );
    let reply = pool
        .chat(Tier::DeepReasoning, &prompt, Some(system), 1200, true)
        .await?;
    let cost = estimate_cost_usd(
        &reply.model,
        reply.prompt_tokens,
        reply.completion_tokens,
        models_cfg.as_ref(),
    );
    persist_cost(store, mission_id, cost, "jit_edit");
    let cleaned = reply
        .text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let mut edit: EditFileSpec =
        serde_json::from_str(cleaned).map_err(|e| format!("JIT edit JSON parse failed: {e}"))?;
    if edit.path.trim().is_empty() {
        edit.path = orig.path.clone();
    }
    Ok(edit)
}

async fn attempt_step_repair(
    store: &MissionStore,
    pool: &ProviderPool,
    mission_id: &str,
    step: &MissionStepRecord,
    wt_path: &Path,
    err_detail: &str,
) -> Result<(StepKind, Value, String), String> {
    let diff_stat = match git_stdout_checked(wt_path, &["diff", "--stat"]).await {
        Ok(out) => out,
        Err(err) => {
            warn!(%mission_id, step_seq = step.seq, %err, "git diff --stat unavailable for repair context");
            String::new()
        }
    };
    let current_file_ctx = match step.spec_json.get("path").and_then(|v| v.as_str()) {
        Some(rel) => match resolve_bounded_worktree_path(wt_path, rel) {
            Ok(bounded) => match std::fs::read_to_string(&bounded) {
                Ok(s) => format!("\nCurrent file `{rel}`:\n```\n{}\n```\n", clip(&s, 2200)),
                Err(err) => {
                    warn!(%mission_id, step_seq = step.seq, path = rel, %err, "could not read file for repair context");
                    String::new()
                }
            },
            Err(err) => {
                warn!(%mission_id, step_seq = step.seq, path = rel, %err, "skipped out-of-bounds path in repair context");
                String::new()
            }
        },
        None => String::new(),
    };
    let models_cfg = ModelsConfig::load(&ModelsConfig::default_path()).ok();

    let system = "You repair failed engineering steps inside an isolated git worktree. Output ONLY valid JSON: either {\"action\":\"edit\",\"path\":\"rel/file\",\"mode\":\"replace\",\"target\":\"EXACT verbatim old text from current file\",\"replacement\":\"new text\"} OR {\"action\":\"argv\",\"argv\":[\"cargo\",\"check\"]}. Must DIFFER from the previous failed spec. Never use bash -c.";
    let prompt = format!(
        "Failed step #{seq} ({kind}): {title}\nPrevious failed spec: {spec}\nGit diff stat:\n{diff_stat}{current_file_ctx}\nFull failure output:\n{err}\n\nProvide a DIFFERENT targeted repair JSON.",
        seq = step.seq,
        kind = step.kind.as_str(),
        title = step.title,
        spec = step.spec_json,
        err = clip(err_detail, 2400),
    );
    let reply = pool
        .chat(Tier::DeepReasoning, &prompt, Some(system), 1200, true)
        .await?;
    let cost = estimate_cost_usd(
        &reply.model,
        reply.prompt_tokens,
        reply.completion_tokens,
        models_cfg.as_ref(),
    );
    persist_cost(store, mission_id, cost, "step_repair");

    let cleaned = reply
        .text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let val: Value =
        serde_json::from_str(cleaned).map_err(|e| format!("repair JSON parse failed: {e}"))?;
    let action = val.get("action").and_then(|v| v.as_str()).unwrap_or("");
    if action == "edit" {
        let mut edit: EditFileSpec =
            serde_json::from_value(val.clone()).map_err(|e| format!("repair edit spec: {e}"))?;
        if edit.path.trim().is_empty() {
            if let Some(p) = step.spec_json.get("path").and_then(|v| v.as_str()) {
                edit.path = p.to_string();
            }
        }
        let new_spec = serde_json::to_value(&edit).unwrap_or_else(|_| val.clone());
        if new_spec == step.spec_json {
            return Err("repair edit repeated identical failed patch".into());
        }
        if step.kind == StepKind::EditFile {
            Ok((
                step.kind,
                new_spec,
                "synthesized distinct edit patch".into(),
            ))
        } else {
            let summary = apply_edit_in_worktree(wt_path, &edit)?;
            Ok((step.kind, step.spec_json.clone(), summary))
        }
    } else if let Ok(argv) = extract_argv_from_spec(&val) {
        let mut updated = step.spec_json.clone();
        if let Some(obj) = updated.as_object_mut() {
            obj.remove("command");
            obj.insert("argv".into(), json!(argv));
        } else {
            updated = json!({ "argv": argv });
        }
        if updated == step.spec_json {
            return Err("repair argv repeated identical failed command".into());
        }
        Ok((
            step.kind,
            updated,
            format!("updated step argv -> {}", argv.join(" ")),
        ))
    } else {
        Err(format!("unusable repair JSON: {cleaned}"))
    }
}

async fn run_one_mission(
    bb: Arc<Blackboard>,
    store: Arc<MissionStore>,
    pool: Arc<ProviderPool>,
    snap: SharedSnapshot,
    cfg: SharedConfig,
    mission_id: String,
) {
    let Some(mut detail) = (match store.get_mission(&mission_id) {
        Ok(d) => d,
        Err(err) => {
            warn!(%mission_id, %err, "failed loading mission for execution");
            return;
        }
    }) else {
        return;
    };

    let repo_path = PathBuf::from(&detail.mission.repo_path);
    let (wt_path, branch) = match ensure_mission_worktree(&repo_path, &mission_id).await {
        Ok(wb) => wb,
        Err(err) => {
            fail_mission(
                &store,
                &bb,
                &mission_id,
                None,
                None,
                "Worktree initialization failed",
                Some(&err),
            )
            .await;
            return;
        }
    };
    let wt_s = wt_path.display().to_string();
    let repo_status_before = match git_stdout_checked(&repo_path, &["status", "--porcelain"]).await
    {
        Ok(status) => status,
        Err(err) => {
            fail_mission(
                &store,
                &bb,
                &mission_id,
                None,
                Some((&wt_s, &branch)),
                "Main repo git status precheck failed",
                Some(&err),
            )
            .await;
            cleanup_mission_worktree(&repo_path, &wt_path).await;
            return;
        }
    };

    if detail.steps.is_empty() {
        if !persist_status(
            &store,
            &mission_id,
            MissionStatus::Planning,
            Some(0),
            Some((&wt_s, &branch)),
            Some("Planning multi-step execution"),
            None,
        ) {
            cleanup_mission_worktree(&repo_path, &wt_path).await;
            return;
        }
        match plan_mission_steps(&store, &pool, &detail.mission, &wt_path, &snap).await {
            Ok(planned) => {
                if let Err(err) = store.replace_steps(&mission_id, &planned) {
                    fail_mission(
                        &store,
                        &bb,
                        &mission_id,
                        None,
                        None,
                        "Could not persist planned steps",
                        Some(&err),
                    )
                    .await;
                    cleanup_mission_worktree(&repo_path, &wt_path).await;
                    return;
                }
                match serde_json::to_string_pretty(&planned) {
                    Ok(plan_json) => persist_artifact(&store, &mission_id, 0, "plan", &plan_json),
                    Err(err) => {
                        warn!(%mission_id, %err, "failed serializing planned steps artifact")
                    }
                }
                match store.get_mission(&mission_id) {
                    Ok(Some(reloaded)) => detail = reloaded,
                    Ok(None) => {
                        tracing::error!(%mission_id, "mission vanished after persisting plan");
                        cleanup_mission_worktree(&repo_path, &wt_path).await;
                        return;
                    }
                    Err(err) => {
                        tracing::error!(%mission_id, %err, "failed reloading mission after plan");
                        cleanup_mission_worktree(&repo_path, &wt_path).await;
                        return;
                    }
                }
            }
            Err(err) => {
                fail_mission(
                    &store,
                    &bb,
                    &mission_id,
                    None,
                    Some((&wt_s, &branch)),
                    "Mission planning failed",
                    Some(&err),
                )
                .await;
                cleanup_mission_worktree(&repo_path, &wt_path).await;
                return;
            }
        }
    }

    if !persist_status(
        &store,
        &mission_id,
        MissionStatus::Running,
        None,
        Some((&wt_s, &branch)),
        Some(&format!("Running {} steps", detail.steps.len())),
        None,
    ) {
        cleanup_mission_worktree(&repo_path, &wt_path).await;
        return;
    }
    bb.emit(ButtersauceEvent::job(
        &mission_id,
        "mission",
        "running",
        Some(json!({ "steps": detail.steps.len(), "worktree": wt_s, "branch": branch })),
    ))
    .await;

    let max_repairs = cfg.read().planner.max_retries.clamp(1, MAX_REPAIR_ATTEMPTS);

    for mut step in detail.steps {
        if matches!(step.status, StepStatus::Passed | StepStatus::Skipped) {
            continue;
        }
        if let Ok(Some(fresh)) = store.get_mission(&mission_id) {
            if fresh.mission.status == MissionStatus::Cancelled {
                cleanup_mission_worktree(&repo_path, &wt_path).await;
                return;
            }
        }

        if !persist_status(
            &store,
            &mission_id,
            MissionStatus::Running,
            Some(step.seq),
            None,
            Some(&format!("Step {}: {}", step.seq, step.title)),
            None,
        ) {
            cleanup_mission_worktree(&repo_path, &wt_path).await;
            return;
        }

        if step.kind == StepKind::Approve {
            let approved_now = store
                .get_mission(&mission_id)
                .ok()
                .flatten()
                .map(|d| d.mission.approved)
                .unwrap_or(false);
            if !approved_now {
                if !persist_status(
                    &store,
                    &mission_id,
                    MissionStatus::WaitingApproval,
                    Some(step.seq),
                    None,
                    Some(&format!(
                        "Waiting HUD approval at step {}: {}",
                        step.seq, step.title
                    )),
                    None,
                ) {
                    cleanup_mission_worktree(&repo_path, &wt_path).await;
                    return;
                }
                bb.emit(ButtersauceEvent::job(
                    &mission_id,
                    "mission",
                    "waiting_approval",
                    Some(json!({ "step": step.seq, "title": step.title })),
                ))
                .await;
                return;
            }
            if !persist_step(
                &store,
                (&mission_id, step.id),
                StepStatus::Passed,
                1,
                None,
                ("approved", ""),
                None,
            ) {
                cleanup_mission_worktree(&repo_path, &wt_path).await;
                return;
            }
            continue;
        }

        let mut attempt = step.attempts;
        let mut current_spec = step.spec_json.clone();
        loop {
            attempt += 1;
            if !persist_step(
                &store,
                (&mission_id, step.id),
                StepStatus::Running,
                attempt,
                Some(&current_spec),
                ("", ""),
                None,
            ) {
                cleanup_mission_worktree(&repo_path, &wt_path).await;
                return;
            }

            let exec_res: Result<(String, String), (String, String, String)> = match step.kind {
                StepKind::EditFile => {
                    match serde_json::from_value::<EditFileSpec>(current_spec.clone()) {
                        Ok(mut edit) => match resolve_bounded_worktree_path(&wt_path, &edit.path) {
                            Err(e) => Err((String::new(), e.clone(), e)),
                            Ok(target_path) => {
                                if edit.mode.as_deref() != Some("overwrite") {
                                    match std::fs::read_to_string(&target_path) {
                                        Ok(real_contents) => {
                                            let tgt = edit.target.as_deref().unwrap_or("");
                                            if tgt.is_empty() || !real_contents.contains(tgt) {
                                                match generate_jit_edit_in_worktree(
                                                    &store,
                                                    &pool,
                                                    &mission_id,
                                                    &step,
                                                    &wt_path,
                                                    &edit,
                                                    &real_contents,
                                                )
                                                .await
                                                {
                                                    Ok(jit_edit) => {
                                                        edit = jit_edit;
                                                        match serde_json::to_value(&edit) {
                                                            Ok(v) => current_spec = v,
                                                            Err(err) => {
                                                                warn!(%mission_id, step_seq = step.seq, %err, "failed serializing JIT edit spec")
                                                            }
                                                        }
                                                    }
                                                    Err(err) => {
                                                        warn!(%mission_id, step_seq = step.seq, %err, "JIT edit generation failed; proceeding with original edit")
                                                    }
                                                }
                                            }
                                        }
                                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                                        Err(err) => {
                                            warn!(%mission_id, step_seq = step.seq, path = %edit.path, %err, "failed reading target file before edit")
                                        }
                                    }
                                }
                                match apply_edit_in_worktree(&wt_path, &edit) {
                                    Ok(summary) => {
                                        match git_stdout_checked(
                                            &wt_path,
                                            &["diff", "--", &edit.path],
                                        )
                                        .await
                                        {
                                            Ok(diff) if !diff.trim().is_empty() => {
                                                persist_artifact(
                                                    &store,
                                                    &mission_id,
                                                    step.seq,
                                                    "diff",
                                                    &diff,
                                                );
                                            }
                                            Ok(_) => {}
                                            Err(err) => {
                                                warn!(%mission_id, step_seq = step.seq, path = %edit.path, %err, "step git diff capture failed");
                                            }
                                        }
                                        Ok((summary, String::new()))
                                    }
                                    Err(e) => Err((String::new(), e.clone(), e)),
                                }
                            }
                        },
                        Err(e) => Err((String::new(), e.to_string(), e.to_string())),
                    }
                }
                StepKind::Inspect | StepKind::Command | StepKind::Verify => {
                    match extract_argv_from_spec(&current_spec) {
                        Ok(argv) => {
                            if let Err(e) = reject_out_of_worktree_args(&argv, &wt_path, &repo_path)
                            {
                                Err((String::new(), e.clone(), e))
                            } else {
                                let target_dir = mission_cargo_target_dir(&repo_path);
                                let cargo_envs = [("CARGO_TARGET_DIR", target_dir.as_str())];
                                let envs: &[(&str, &str)] =
                                    if argv[0] == "cargo" { &cargo_envs } else { &[] };
                                match buttersauce_sandbox::run_async_in_env(
                                    &argv[0],
                                    &argv[1..],
                                    Some(&wt_path),
                                    envs,
                                )
                                .await
                                {
                                    Ok(out) if out.success => Ok((out.stdout, out.stderr)),
                                    Ok(out) => {
                                        let combined = if out.stderr.trim().is_empty() {
                                            clip(&out.stdout, 800)
                                        } else if out.stdout.trim().is_empty() {
                                            clip(&out.stderr, 800)
                                        } else {
                                            format!(
                                                "{}\n{}",
                                                clip(&out.stderr, 400),
                                                clip(&out.stdout, 400)
                                            )
                                        };
                                        Err((
                                            out.stdout,
                                            out.stderr,
                                            format!("exit {}: {}", out.code, combined),
                                        ))
                                    }
                                    Err(e) => Err((String::new(), e.to_string(), e.to_string())),
                                }
                            }
                        }
                        Err(e) => Err((String::new(), e.clone(), e)),
                    }
                }
                StepKind::Approve => Ok(("approved".into(), String::new())),
            };

            match exec_res {
                Ok((stdout, stderr)) => {
                    if !persist_step(
                        &store,
                        (&mission_id, step.id),
                        StepStatus::Passed,
                        attempt,
                        Some(&current_spec),
                        (&stdout, &stderr),
                        None,
                    ) {
                        cleanup_mission_worktree(&repo_path, &wt_path).await;
                        return;
                    }
                    if !stdout.trim().is_empty() {
                        persist_artifact(
                            &store,
                            &mission_id,
                            step.seq,
                            "step_output",
                            &clip(&stdout, 6000),
                        );
                    }
                    break;
                }
                Err((stdout, stderr, err_msg)) => {
                    if !persist_step(
                        &store,
                        (&mission_id, step.id),
                        StepStatus::Failed,
                        attempt,
                        Some(&current_spec),
                        (&stdout, &stderr),
                        Some(&err_msg),
                    ) {
                        cleanup_mission_worktree(&repo_path, &wt_path).await;
                        return;
                    }
                    if attempt >= max_repairs {
                        let summary = format!("Step {} failed after {attempt} attempts", step.seq);
                        fail_mission(
                            &store,
                            &bb,
                            &mission_id,
                            Some(step.seq),
                            None,
                            &summary,
                            Some(&err_msg),
                        )
                        .await;
                        bb.emit(ButtersauceEvent::job(
                            &mission_id,
                            "mission",
                            "failed",
                            Some(json!({ "step": step.seq, "error": err_msg })),
                        ))
                        .await;
                        cleanup_mission_worktree(&repo_path, &wt_path).await;
                        return;
                    }
                    step.spec_json = current_spec.clone();
                    let err_blob =
                        format!("error: {err_msg}\nstdout:\n{stdout}\nstderr:\n{stderr}");
                    match attempt_step_repair(
                        &store,
                        &pool,
                        &mission_id,
                        &step,
                        &wt_path,
                        &err_blob,
                    )
                    .await
                    {
                        Ok((_, new_spec, note)) => {
                            current_spec = new_spec;
                            persist_artifact(
                                &store,
                                &mission_id,
                                step.seq,
                                "repair",
                                &format!("attempt {attempt}: {note}"),
                            );
                        }
                        Err(repair_err) => {
                            warn!(%mission_id, step_seq = step.seq, %repair_err, "mission step repair could not synthesize fix");
                        }
                    }
                }
            }
        }
    }

    // Final Rust build verification if Rust sources or manifests changed in the worktree.
    let changed_files = match git_stdout_checked(&wt_path, &["diff", "--name-only"]).await {
        Ok(files) => files,
        Err(err) => {
            fail_mission(
                &store,
                &bb,
                &mission_id,
                None,
                None,
                "Worktree git diff --name-only failed; blocked ready_to_merge",
                Some(&err),
            )
            .await;
            cleanup_mission_worktree(&repo_path, &wt_path).await;
            return;
        }
    };
    let rust_touched = changed_files
        .lines()
        .any(|l| l.ends_with(".rs") || l.ends_with("Cargo.toml"));
    if rust_touched && wt_path.join("Cargo.toml").exists() {
        let target_dir = mission_cargo_target_dir(&repo_path);
        let cargo_envs = [("CARGO_TARGET_DIR", target_dir.as_str())];
        let check = buttersauce_sandbox::run_async_in_env(
            "cargo",
            &["check", "--workspace", "--quiet"],
            Some(&wt_path),
            &cargo_envs,
        )
        .await;
        match check {
            Ok(out) if out.success => {}
            Ok(out) => {
                let err = format!(
                    "final cargo check failed: {}",
                    format_cargo_failure_hint(&clip(&out.stderr, 800))
                );
                fail_mission(
                    &store,
                    &bb,
                    &mission_id,
                    None,
                    None,
                    "Final Rust verification failed",
                    Some(&err),
                )
                .await;
                cleanup_mission_worktree(&repo_path, &wt_path).await;
                return;
            }
            Err(e) => {
                let err = format!("final cargo check spawn failed: {e}");
                fail_mission(
                    &store,
                    &bb,
                    &mission_id,
                    None,
                    None,
                    "Final Rust verification failed",
                    Some(&err),
                )
                .await;
                cleanup_mission_worktree(&repo_path, &wt_path).await;
                return;
            }
        }
        let mut pkg_args: Vec<String> = vec!["test".into(), "--quiet".into()];
        let mut touched_pkgs: Vec<String> = changed_files
            .lines()
            .filter_map(|l| {
                l.strip_prefix("crates/")
                    .and_then(|rest| rest.split('/').next())
            })
            .map(str::to_string)
            .collect();
        touched_pkgs.sort();
        touched_pkgs.dedup();
        if changed_files.lines().any(|l| l == "Cargo.toml") || touched_pkgs.is_empty() {
            pkg_args.push("--workspace".into());
        } else {
            for p in touched_pkgs {
                pkg_args.push("-p".into());
                pkg_args.push(p);
            }
        }
        let pkg_refs: Vec<&str> = pkg_args.iter().map(String::as_str).collect();
        match buttersauce_sandbox::run_async_in_env("cargo", &pkg_refs, Some(&wt_path), &cargo_envs)
            .await
        {
            Ok(out) if out.success => {}
            Ok(out) => {
                let err = format!(
                    "final cargo test failed: {}",
                    format_cargo_failure_hint(&clip(&out.stderr, 800))
                );
                fail_mission(
                    &store,
                    &bb,
                    &mission_id,
                    None,
                    None,
                    "Final Rust test verification failed",
                    Some(&err),
                )
                .await;
                cleanup_mission_worktree(&repo_path, &wt_path).await;
                return;
            }
            Err(e) => {
                let err = format!("final cargo test spawn failed: {e}");
                fail_mission(
                    &store,
                    &bb,
                    &mission_id,
                    None,
                    None,
                    "Final Rust test verification failed",
                    Some(&err),
                )
                .await;
                cleanup_mission_worktree(&repo_path, &wt_path).await;
                return;
            }
        }
    }

    if let Ok(Some(details)) = store.get_mission(&mission_id) {
        if details.steps.iter().any(|s| {
            s.status == StepStatus::Failed
                && (s.kind == StepKind::Verify || s.title.to_ascii_lowercase().contains("test"))
        }) {
            fail_mission(
                &store,
                &bb,
                &mission_id,
                None,
                None,
                "Mission verification/test step failed; blocked ready_to_merge",
                None,
            )
            .await;
            cleanup_mission_worktree(&repo_path, &wt_path).await;
            return;
        }
    }

    let repo_status_after = match git_stdout_checked(&repo_path, &["status", "--porcelain"]).await {
        Ok(status) => status,
        Err(err) => {
            fail_mission(
                &store,
                &bb,
                &mission_id,
                None,
                None,
                "Main repo git status postcheck failed; blocked ready_to_merge",
                Some(&err),
            )
            .await;
            cleanup_mission_worktree(&repo_path, &wt_path).await;
            return;
        }
    };
    if repo_status_after != repo_status_before {
        fail_mission(
            &store,
            &bb,
            &mission_id,
            None,
            None,
            "Mission modified files outside its worktree; blocked ready_to_merge",
            Some("main repo git status changed during mission execution"),
        )
        .await;
        cleanup_mission_worktree(&repo_path, &wt_path).await;
        return;
    }

    let final_diff = match git_stdout_checked(&wt_path, &["diff"]).await {
        Ok(diff) => diff,
        Err(err) => {
            fail_mission(
                &store,
                &bb,
                &mission_id,
                None,
                None,
                "Worktree git diff failed; blocked ready_to_merge",
                Some(&err),
            )
            .await;
            cleanup_mission_worktree(&repo_path, &wt_path).await;
            return;
        }
    };
    let wt_porcelain = match git_stdout_checked(&wt_path, &["status", "--porcelain"]).await {
        Ok(porcelain) => porcelain,
        Err(err) => {
            fail_mission(
                &store,
                &bb,
                &mission_id,
                None,
                None,
                "Worktree git status failed; blocked ready_to_merge",
                Some(&err),
            )
            .await;
            cleanup_mission_worktree(&repo_path, &wt_path).await;
            return;
        }
    };
    if !has_nonempty_worktree_diff(&final_diff, &wt_porcelain) {
        fail_mission(
            &store,
            &bb,
            &mission_id,
            None,
            None,
            "Mission produced empty diff; blocked ready_to_merge",
            None,
        )
        .await;
        cleanup_mission_worktree(&repo_path, &wt_path).await;
        return;
    }
    if !final_diff.trim().is_empty() {
        persist_artifact(&store, &mission_id, 0, "final_diff", &final_diff);
    }

    let approval_pending = store
        .get_mission(&mission_id)
        .ok()
        .flatten()
        .is_some_and(|d| d.mission.approval_required && !d.mission.approved);
    if approval_pending {
        if !persist_status(
            &store,
            &mission_id,
            MissionStatus::WaitingApproval,
            None,
            Some((&wt_s, &branch)),
            Some("Verified in worktree; waiting operator approval"),
            None,
        ) {
            bb.emit(ButtersauceEvent::job(
                &mission_id,
                "mission",
                "failed",
                Some(json!({ "error": "failed persisting waiting_approval state" })),
            ))
            .await;
            cleanup_mission_worktree(&repo_path, &wt_path).await;
            return;
        }
        bb.emit(ButtersauceEvent::job(
            &mission_id,
            "mission",
            "waiting_approval",
            Some(json!({ "worktree": wt_s, "branch": branch })),
        ))
        .await;
        return;
    }

    if !persist_status(
        &store,
        &mission_id,
        MissionStatus::ReadyToMerge,
        None,
        Some((&wt_s, &branch)),
        Some("All steps verified cleanly in isolated git worktree"),
        None,
    ) {
        bb.emit(ButtersauceEvent::job(
            &mission_id,
            "mission",
            "failed",
            Some(json!({ "error": "failed persisting ready_to_merge state" })),
        ))
        .await;
        cleanup_mission_worktree(&repo_path, &wt_path).await;
        return;
    }
    bb.emit(ButtersauceEvent::ready_to_merge(
        &mission_id,
        wt_s,
        branch,
        true,
    ))
    .await;
    info!(%mission_id, "mission ready_to_merge");
    let repo_c = repo_path.clone();
    let wt_c = wt_path.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(120)).await;
        cleanup_mission_worktree(&repo_c, &wt_c).await;
    });
}

pub async fn run_mission_engine(
    bb: Arc<Blackboard>,
    store: Arc<MissionStore>,
    pool: Arc<ProviderPool>,
    snap: SharedSnapshot,
    cfg: SharedConfig,
) {
    info!("durable Mission/DAG engine online");
    startup_sweep_worktrees(&crate::config::default_repo_dir()).await;
    let in_flight: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    loop {
        tick.tick().await;
        let resumable = match store.list_resumable() {
            Ok(list) => list,
            Err(err) => {
                warn!(%err, "failed polling resumable missions");
                continue;
            }
        };
        for m in resumable {
            let can_spawn = {
                let mut g = in_flight
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if g.len() >= MAX_ACTIVE_MISSIONS || g.contains(&m.id) {
                    false
                } else {
                    g.insert(m.id.clone());
                    true
                }
            };
            if !can_spawn {
                continue;
            }
            let bb = Arc::clone(&bb);
            let store = Arc::clone(&store);
            let pool = Arc::clone(&pool);
            let snap = Arc::clone(&snap);
            let cfg = Arc::clone(&cfg);
            let tracker = Arc::clone(&in_flight);
            let mid = m.id.clone();
            tokio::spawn(async move {
                run_one_mission(bb, store, pool, snap, cfg, mid.clone()).await;
                let mut g = tracker
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                g.remove(&mid);
            });
        }
    }
}

/// Match a whitespace-drifted multi-line snippet strictly when it matches uniquely (1 span).
fn find_unique_normalized_line_span(
    existing: &str,
    needle: &str,
) -> Result<Option<(usize, usize)>, usize> {
    let needle_lines: Vec<&str> = needle
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if needle_lines.is_empty() {
        return Ok(None);
    }

    let mut file_lines: Vec<(usize, usize, &str)> = Vec::new();
    let mut offset = 0usize;
    for chunk in existing.split_inclusive('\n') {
        let len = chunk.len();
        let trimmed = chunk.trim();
        if !trimmed.is_empty() {
            file_lines.push((offset, offset + len, trimmed));
        }
        offset += len;
    }
    if file_lines.len() < needle_lines.len() {
        return Ok(None);
    }

    let mut matches: Vec<(usize, usize)> = Vec::new();
    for start_idx in 0..=(file_lines.len() - needle_lines.len()) {
        if (0..needle_lines.len()).all(|k| file_lines[start_idx + k].2 == needle_lines[k]) {
            let byte_start = file_lines[start_idx].0;
            let byte_end = file_lines[start_idx + needle_lines.len() - 1].1;
            matches.push((byte_start, byte_end));
        }
    }
    match matches.len() {
        0 => Ok(None),
        1 => Ok(Some(matches[0])),
        n => Err(n),
    }
}

/// Append actionable self-repair hints for common compiler failures seen in missions.sqlite.
pub(crate) fn format_cargo_failure_hint(stderr: &str) -> String {
    if stderr.contains("E0428") && stderr.contains("`tests` is defined multiple times") {
        return format!(
            "{stderr}\nHint: this file already contains `mod tests`; insert new `#[test]` functions inside the existing `mod tests` block instead of declaring a second `mod tests`."
        );
    }
    stderr.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("buttersauce_mission_{tag}_{}", Uuid::new_v4()));
        if let Err(err) = std::fs::create_dir_all(&p) {
            panic!("failed creating temp dir {}: {err}", p.display());
        }
        p
    }

    fn cleanup_temp_dir(path: &Path) {
        if let Err(err) = std::fs::remove_dir_all(path) {
            eprintln!("cleanup_temp_dir {}: {err}", path.display());
        }
    }

    #[test]
    fn mission_store_persists_and_resumes_multi_step_plan() {
        let dir = temp_dir("persist");
        let db = dir.join("missions.sqlite");
        let repo = dir.join("repo");
        if let Err(err) = std::fs::create_dir_all(&repo) {
            panic!("failed creating temp repo dir: {err}");
        }

        let mission_id = {
            let store = MissionStore::open(&db).expect("open mission store");
            let rec = store
                .create_mission("Execute 26-step refactor", &repo, 30, true)
                .expect("create mission");
            assert_eq!(rec.status, MissionStatus::Queued);
            assert_eq!(rec.max_steps, 30);

            let planned: Vec<PlannedStep> = (1..=26)
                .map(|i| PlannedStep {
                    kind: if i == 26 {
                        StepKind::Verify
                    } else if i % 5 == 0 {
                        StepKind::EditFile
                    } else {
                        StepKind::Inspect
                    },
                    title: format!("Step {i}"),
                    spec: if i % 5 == 0 {
                        json!({ "path": "src/lib.rs", "content": "// updated\n" })
                    } else {
                        json!({ "argv": ["git", "status", "--short"] })
                    },
                })
                .collect();
            let steps = store
                .replace_steps(&rec.id, &planned)
                .expect("persist 26 steps");
            assert_eq!(steps.len(), 26);

            store
                .update_step(steps[0].id, StepStatus::Passed, 1, None, ("ok", ""), None)
                .expect("mark step 1 passed");
            store
                .set_status(
                    &rec.id,
                    MissionStatus::Running,
                    Some(2),
                    Some((
                        "/tmp/buttersauce-wt-mission-test",
                        "buttersauce/mission-test",
                    )),
                    Some("Resuming step 2"),
                    None,
                )
                .expect("set running");
            store.add_cost(&rec.id, 0.0042).expect("add cost");
            store
                .add_artifact(&rec.id, 1, "diff", "+line")
                .expect("add artifact");
            rec.id
        };

        // Reopen database cleanly to simulate service restart.
        let reopened = MissionStore::open(&db).expect("reopen mission store");
        let resumable = reopened.list_resumable().expect("list resumable");
        assert_eq!(resumable.len(), 1);
        assert_eq!(resumable[0].id, mission_id);
        assert_eq!(resumable[0].status, MissionStatus::Running);
        assert!((resumable[0].total_cost_usd - 0.0042).abs() < 1e-6);

        let detail = reopened
            .get_mission(&mission_id)
            .expect("get detail")
            .expect("mission exists");
        assert_eq!(detail.steps.len(), 26);
        assert_eq!(detail.steps[0].status, StepStatus::Passed);
        assert_eq!(detail.steps[1].status, StepStatus::Pending);
        assert_eq!(detail.artifacts.len(), 1);

        cleanup_temp_dir(&dir);
    }

    #[test]
    fn mission_edit_file_enforces_worktree_bounds() {
        let wt = temp_dir("bounds");
        assert!(resolve_bounded_worktree_path(&wt, "../escape.rs").is_err());
        assert!(resolve_bounded_worktree_path(&wt, "/etc/passwd").is_err());
        assert!(resolve_bounded_worktree_path(&wt, ".git/config").is_err());
        assert!(resolve_bounded_worktree_path(&wt, ".env").is_err());
        assert!(resolve_bounded_worktree_path(&wt, "sub/.ssh/id_ed25519").is_err());

        let create_msg = apply_edit_in_worktree(
            &wt,
            &EditFileSpec {
                path: "src/sample.rs".into(),
                target: None,
                replacement: None,
                content: Some("pub fn answer() -> i32 { 41 }\n".into()),
                mode: None,
            },
        )
        .expect("bounded file create");
        assert!(create_msg.contains("src/sample.rs"));

        let patch_msg = apply_edit_in_worktree(
            &wt,
            &EditFileSpec {
                path: "src/sample.rs".into(),
                target: Some("41".into()),
                replacement: Some("42".into()),
                content: None,
                mode: None,
            },
        )
        .expect("bounded search/replace patch");
        assert!(patch_msg.contains("patched"));
        let final_txt = std::fs::read_to_string(wt.join("src/sample.rs")).expect("read patched");
        assert_eq!(final_txt, "pub fn answer() -> i32 { 42 }\n");

        // Append mode must succeed even when a model also emits a stale target snippet.
        let append_msg = apply_edit_in_worktree(
            &wt,
            &EditFileSpec {
                path: "src/sample.rs".into(),
                target: Some("nonexistent stale target".into()),
                replacement: Some("ignored".into()),
                content: Some("// appended\n".into()),
                mode: Some("append".into()),
            },
        )
        .expect("append mode with stale target");
        assert!(append_msg.contains("appended"));
        assert!(std::fs::read_to_string(wt.join("src/sample.rs"))
            .expect("read appended")
            .ends_with("// appended\n"));

        cleanup_temp_dir(&wt);
    }

    #[test]
    fn mission_approval_and_cancel_state_transitions() {
        let dir = temp_dir("transitions");
        let db = dir.join("missions.sqlite");
        let store = MissionStore::open(&db).expect("open store");
        let m = store
            .create_mission("Check approval and cancel", &dir, 10, true)
            .expect("create mission");
        store
            .set_status(
                &m.id,
                MissionStatus::WaitingApproval,
                None,
                None,
                None,
                None,
            )
            .expect("set waiting_approval");
        assert!(store.approve_mission(&m.id).expect("approve"));
        let after_approve = store.get_mission(&m.id).expect("get").expect("some");
        assert!(after_approve.mission.approved);
        assert_eq!(after_approve.mission.status, MissionStatus::Running);

        assert!(store.cancel_mission(&m.id).expect("cancel"));
        let after_cancel = store.get_mission(&m.id).expect("get").expect("some");
        assert_eq!(after_cancel.mission.status, MissionStatus::Cancelled);

        cleanup_temp_dir(&dir);
    }

    #[test]
    fn mission_worktree_guards_reject_escape_and_empty_diff() {
        let root = temp_dir("guard");
        let repo = root.join("repo");
        let wt = root.join("wt");
        let outside = root.join("outside.txt");
        std::fs::create_dir_all(&repo).expect("mkdir repo");
        std::fs::create_dir_all(&wt).expect("mkdir wt");
        std::fs::write(&outside, "secret").expect("write outside");

        let link = wt.join("escape_link");
        std::os::unix::fs::symlink(&outside, &link).expect("create symlink");
        assert!(resolve_bounded_worktree_path(&wt, "escape_link").is_err());

        let repo_cargo = repo.join("Cargo.toml").display().to_string();
        assert!(reject_out_of_worktree_args(
            &["git".into(), "add".into(), "../escape.rs".into()],
            &wt,
            &repo
        )
        .is_err());
        assert!(reject_out_of_worktree_args(
            &["cargo".into(), format!("--manifest-path={repo_cargo}")],
            &wt,
            &repo
        )
        .is_err());
        assert!(reject_out_of_worktree_args(
            &[
                "cp".into(),
                "a.rs".into(),
                repo.join("a.rs").display().to_string()
            ],
            &wt,
            &repo
        )
        .is_err());
        assert!(reject_out_of_worktree_args(
            &[
                "cargo".into(),
                "test".into(),
                "-p".into(),
                "buttersauce-hive".into()
            ],
            &wt,
            &repo
        )
        .is_ok());

        assert!(!has_nonempty_worktree_diff("", ""));
        assert!(!has_nonempty_worktree_diff("  \n ", "\t\n"));
        assert!(has_nonempty_worktree_diff("diff --git a/x b/x\n+hi", ""));
        assert!(has_nonempty_worktree_diff("", "?? src/new_file.rs\n"));

        cleanup_temp_dir(&root);
    }

    #[tokio::test]
    async fn git_stdout_checked_surfaces_non_repo_failure_and_reads_real_repo() {
        let non_repo = temp_dir("non_git");
        let err = match git_stdout_checked(&non_repo, &["status", "--porcelain"]).await {
            Ok(out) => panic!("expected git failure in non-repo, got stdout: {out:?}"),
            Err(e) => e,
        };
        assert!(
            err.contains("git status --porcelain") && err.contains("exited"),
            "unexpected git error format: {err}"
        );

        let init = match buttersauce_sandbox::run_async_in("git", &["init", "-q"], Some(&non_repo))
            .await
        {
            Ok(o) => o,
            Err(e) => panic!("git init failed: {e}"),
        };
        assert!(init.success, "git init stderr: {}", init.stderr);
        if let Err(e) = std::fs::write(non_repo.join("probe.txt"), "hello\n") {
            panic!("write probe.txt failed: {e}");
        }
        let porcelain = match git_stdout_checked(&non_repo, &["status", "--porcelain"]).await {
            Ok(s) => s,
            Err(e) => panic!("git status --porcelain failed in real repo: {e}"),
        };
        assert!(
            porcelain.contains("?? probe.txt"),
            "expected untracked file in porcelain output, got: {porcelain:?}"
        );
        cleanup_temp_dir(&non_repo);
    }

    #[test]
    fn persist_status_and_step_surface_db_failure_instead_of_swallowing() {
        let dir = temp_dir("db_fail");
        let db = dir.join("missions.sqlite");
        let repo = dir.join("repo");
        if let Err(err) = std::fs::create_dir_all(&repo) {
            panic!("mkdir repo failed: {err}");
        }
        let store = match MissionStore::open(&db) {
            Ok(s) => s,
            Err(e) => panic!("open store failed: {e}"),
        };
        let rec = match store.create_mission("Test DB failure surfacing", &repo, 5, false) {
            Ok(r) => r,
            Err(e) => panic!("create mission failed: {e}"),
        };
        let planned = vec![PlannedStep {
            kind: StepKind::Inspect,
            title: "status".into(),
            spec: json!({"argv": ["git", "status", "--short"]}),
        }];
        if let Err(e) = store.replace_steps(&rec.id, &planned) {
            panic!("replace_steps failed: {e}");
        }
        let detail = match store.get_mission(&rec.id) {
            Ok(Some(d)) => d,
            other => panic!("expected mission detail, got {other:?}"),
        };
        let step_id = detail.steps[0].id;

        // Drop tables on a second connection so subsequent status/step writes fail deterministically.
        let conn = match rusqlite::Connection::open(&db) {
            Ok(c) => c,
            Err(e) => panic!("open raw sqlite failed: {e}"),
        };
        if let Err(e) = conn.execute_batch("DROP TABLE mission_steps; DROP TABLE missions;") {
            panic!("drop tables failed: {e}");
        }

        assert!(
            !persist_status(
                &store,
                &rec.id,
                MissionStatus::ReadyToMerge,
                None,
                None,
                Some("must fail"),
                None,
            ),
            "persist_status must return false on DB write failure"
        );
        assert!(
            !persist_step(
                &store,
                (&rec.id, step_id),
                StepStatus::Passed,
                1,
                None,
                ("ok", ""),
                None,
            ),
            "persist_step must return false on DB write failure"
        );
        cleanup_temp_dir(&dir);
    }

    #[test]
    fn mission_edit_file_recovers_whitespace_drifted_snippet_and_rejects_ambiguous() {
        let content = "fn main() {\n    let x = 1;\n    println!(\"{x}\");\n}\n";
        let drifted = "  let x = 1;\n  println!(\"{x}\");";
        let span = find_unique_normalized_line_span(content, drifted)
            .expect("unique normalized span")
            .expect("should match");
        assert_eq!(
            &content[span.0..span.1],
            "    let x = 1;\n    println!(\"{x}\");\n"
        );

        let dup = "let a = 1;\nlet a = 1;\n";
        assert_eq!(find_unique_normalized_line_span(dup, "let a = 1;"), Err(2));
    }

    #[test]
    fn cargo_failure_hint_explains_duplicate_mod_tests_e0428() {
        let raw = "error[E0428]: the name `tests` is defined multiple times";
        let annotated = format_cargo_failure_hint(raw);
        assert!(annotated.contains("already contains `mod tests`"));
    }
}
