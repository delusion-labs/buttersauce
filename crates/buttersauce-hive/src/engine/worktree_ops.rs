//! Git snapshot, HUD-approved rollback, and isolated worktree verification.

use tracing::warn;

/// Take a libgit2 snapshot ref (`refs/buttersauce/pre-agent-<ts>`) before any agent edit.
/// Refuses if the working tree already has uncommitted tracked changes.
pub fn take_snapshot_ref(repo_path: &std::path::Path) -> Result<String, String> {
    let repo = git2::Repository::discover(repo_path).map_err(|e| e.to_string())?;
    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(false);
    let statuses = repo.statuses(Some(&mut opts)).map_err(|e| e.to_string())?;
    if !statuses.is_empty() {
        return Err("refusing snapshot: tracked working tree is dirty".into());
    }
    let head = repo
        .head()
        .map_err(|e| e.to_string())?
        .peel_to_commit()
        .map_err(|e| e.to_string())?;
    let ts = jiff::Timestamp::now().as_second();
    let ref_name = format!("refs/buttersauce/pre-agent-{ts}");
    repo.reference(&ref_name, head.id(), true, "buttersauce snapshot")
        .map_err(|e| e.to_string())?;
    Ok(ref_name)
}

/// Rollback only when HUD explicitly approved AND the live tree was not pre-dirty before agent action.
pub fn rollback_to_snapshot_ref(
    repo_path: &std::path::Path,
    ref_name: &str,
    hud_approved: bool,
    pre_dirty: bool,
) -> Result<(), String> {
    if !hud_approved {
        return Err("rollback requires explicit HUD approval".into());
    }
    if pre_dirty {
        return Err("refusing rollback on pre-dirty tree".into());
    }
    let repo = git2::Repository::discover(repo_path).map_err(|e| e.to_string())?;
    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(false);
    let statuses = repo.statuses(Some(&mut opts)).map_err(|e| e.to_string())?;
    if !statuses.is_empty() {
        return Err("refusing rollback: working tree has uncommitted tracked changes".into());
    }
    let target = repo
        .find_reference(ref_name)
        .map_err(|e| e.to_string())?
        .peel_to_commit()
        .map_err(|e| e.to_string())?;
    repo.reset(target.as_object(), git2::ResetType::Hard, None)
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Run `cargo check --quiet` inside an isolated temporary git worktree (never touches the live tree),
/// applying the live working tree's dirty tracked diff plus any candidate `agent_edits` on top of HEAD.
pub async fn verify_in_worktree(repo_path: &std::path::Path) -> Result<String, String> {
    verify_in_worktree_with_diff(repo_path, &[]).await
}

pub async fn verify_in_worktree_with_diff(
    repo_path: &std::path::Path,
    agent_edits: &[(String, String)],
) -> Result<String, String> {
    let wt_name = format!("buttersauce-verify-{}", uuid::Uuid::new_v4());
    let wt_dir = std::env::temp_dir().join(&wt_name);
    let repo_p = repo_path.to_path_buf();
    let wt_dir_c = wt_dir.clone();
    let wt_name_c = wt_name.clone();
    let edits = agent_edits.to_vec();

    let applied_count = tokio::task::spawn_blocking(move || -> Result<usize, String> {
        let repo = git2::Repository::discover(&repo_p).map_err(|e| e.to_string())?;
        repo.worktree(&wt_name_c, &wt_dir_c, None)
            .map_err(|e| e.to_string())?;

        let mut applied = 0usize;
        let workdir = repo.workdir().unwrap_or(&repo_p);
        let mut opts = git2::StatusOptions::new();
        opts.include_untracked(false);
        if let Ok(statuses) = repo.statuses(Some(&mut opts)) {
            for entry in statuses.iter() {
                let rel = entry.path().map_err(|e| e.to_string())?;
                let src = workdir.join(rel);
                let dst = wt_dir_c.join(rel);
                if entry.status().is_wt_deleted() {
                    if dst.exists() {
                        std::fs::remove_file(&dst)
                            .map_err(|e| format!("remove deleted {rel} in worktree: {e}"))?;
                        applied += 1;
                    }
                } else if src.is_file() {
                    if let Some(parent) = dst.parent() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| format!("mkdir {rel} in worktree: {e}"))?;
                    }
                    std::fs::copy(&src, &dst)
                        .map_err(|e| format!("copy dirty {rel} into worktree: {e}"))?;
                    applied += 1;
                }
            }
        }

        for (rel_path, content) in edits {
            let clean_rel = rel_path.trim_start_matches('/');
            let dst = wt_dir_c.join(clean_rel);
            if !dst.starts_with(&wt_dir_c) {
                return Err(format!("rejected path escape in agent edit: {rel_path}"));
            }
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("mkdir agent edit {clean_rel}: {e}"))?;
            }
            std::fs::write(&dst, content)
                .map_err(|e| format!("write agent edit {clean_rel}: {e}"))?;
            applied += 1;
        }
        Ok(applied)
    })
    .await
    .map_err(|e| e.to_string())??;

    let chk =
        buttersauce_sandbox::run_async_in("cargo", &["check", "--quiet"], Some(&wt_dir)).await;

    let repo_p = repo_path.to_path_buf();
    let wt_dir_rm = wt_dir.clone();
    if let Err(err) = tokio::task::spawn_blocking(move || {
        drop(std::fs::remove_dir_all(&wt_dir_rm));
        if let Ok(repo) = git2::Repository::discover(&repo_p) {
            if let Ok(wt) = repo.find_worktree(&wt_name) {
                let mut prune = git2::WorktreePruneOptions::new();
                prune.valid(true).working_tree(true);
                drop(wt.prune(Some(&mut prune)));
            }
            if let Ok(mut b) = repo.find_branch(&wt_name, git2::BranchType::Local) {
                drop(b.delete());
            }
        }
    })
    .await
    {
        warn!(%err, "worktree cleanup task failed");
    }

    match chk {
        Ok(r) if r.success => Ok(format!(
            "verified_clean_in_worktree (applied_files={applied_count})"
        )),
        Ok(r) => Err(r.stderr.as_str().trim().to_string()),
        Err(e) => Err(e.to_string()),
    }
}
