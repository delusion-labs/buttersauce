//! BUTTERSAUCE omniscience — graph + twin + sense + mesh ($0 API).

pub mod bus;
pub mod graph;
pub mod mesh;
pub mod sense;
pub mod twin;

pub use graph::{
    KnowledgeGraph, SemanticChange, SemanticRecord, SemanticSearchHit, SemanticWorkspace,
    VectorStatus,
};
pub use mesh::MeshRadar;
pub use sense::SenseIngest;
pub use twin::CodeTwin;

use std::sync::{Arc, OnceLock};

static SHARED_WORKSPACE: OnceLock<Arc<SemanticWorkspace>> = OnceLock::new();

pub fn install_shared_workspace(
    workspace: Arc<SemanticWorkspace>,
) -> Result<(), graph::GraphError> {
    match SHARED_WORKSPACE.set(workspace) {
        Ok(()) => Ok(()),
        Err(workspace) => {
            let Some(installed) = SHARED_WORKSPACE.get() else {
                return Err(graph::GraphError::Msg(
                    "shared semantic workspace initialization raced".into(),
                ));
            };
            if installed.path() == workspace.path() {
                Ok(())
            } else {
                Err(graph::GraphError::Msg(format!(
                    "shared semantic workspace already uses {}; cannot replace it with {}",
                    installed.path().display(),
                    workspace.path().display()
                )))
            }
        }
    }
}

pub fn shared_workspace() -> Result<Arc<SemanticWorkspace>, graph::GraphError> {
    if let Some(workspace) = SHARED_WORKSPACE.get() {
        return Ok(Arc::clone(workspace));
    }
    let path = semantic_db_path();
    let extension = semantic_vec_extension_path();
    let workspace = Arc::new(SemanticWorkspace::open_with_vector_extension(
        &path,
        Some(&extension),
    )?);
    install_shared_workspace(Arc::clone(&workspace))?;
    SHARED_WORKSPACE
        .get()
        .cloned()
        .ok_or_else(|| graph::GraphError::Msg("shared semantic workspace was not installed".into()))
}

pub fn semantic_db_path() -> std::path::PathBuf {
    if let Some(explicit) = std::env::var_os("BUTTERSAUCE_SEMANTIC_DB").filter(|v| !v.is_empty()) {
        return std::path::PathBuf::from(explicit);
    }
    if let Some(data_dir) = std::env::var_os("BUTTERSAUCE_DATA_DIR").filter(|v| !v.is_empty()) {
        return std::path::PathBuf::from(data_dir).join("buttersauce_semantic.db");
    }
    let buttersauce_home = std::env::var_os("BUTTERSAUCE_ROOT")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("BUTTERSAUCE_HOME").filter(|v| !v.is_empty()))
        .map(std::path::PathBuf::from)
        .or_else(|| directories::UserDirs::new().map(|dirs| dirs.home_dir().join("buttersauce")))
        .unwrap_or_else(|| std::path::PathBuf::from("buttersauce"));
    buttersauce_home.join("data/buttersauce_semantic.db")
}

pub fn resolve_vec_extension_path(db_path: &std::path::Path) -> std::path::PathBuf {
    if let Some(explicit) = std::env::var_os("BUTTERSAUCE_VEC_EXT").filter(|v| !v.is_empty()) {
        return std::path::PathBuf::from(explicit);
    }
    let db_root_candidate = db_path
        .parent()
        .and_then(std::path::Path::parent)
        .map(|root| root.join("vendor/vec0.so"));
    if let Some(ref cand) = db_root_candidate {
        if cand.exists() {
            return cand.clone();
        }
    }
    for env_key in ["BUTTERSAUCE_ROOT", "BUTTERSAUCE_HOME"] {
        if let Some(root) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
            let cand = std::path::PathBuf::from(root).join("vendor/vec0.so");
            if cand.exists() {
                return cand;
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent();
        for _ in 0..4 {
            if let Some(d) = dir {
                let cand = d.join("vendor/vec0.so");
                if cand.exists() {
                    return cand;
                }
                dir = d.parent();
            } else {
                break;
            }
        }
    }
    for sys_path in [
        "/opt/buttersauce/vendor/vec0.so",
        "/usr/share/buttersauce/vendor/vec0.so",
    ] {
        let cand = std::path::PathBuf::from(sys_path);
        if cand.exists() {
            return cand;
        }
    }
    db_root_candidate.unwrap_or_else(|| std::path::PathBuf::from("buttersauce/vendor/vec0.so"))
}

pub fn semantic_vec_extension_path() -> std::path::PathBuf {
    resolve_vec_extension_path(&semantic_db_path())
}

#[cfg(test)]
mod path_tests {
    use super::semantic_db_path;
    use std::path::PathBuf;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn semantic_db_path_honors_explicit_and_root_env_overrides() {
        let _guard = match ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let saved: Vec<(&str, Option<std::ffi::OsString>)> = [
            "BUTTERSAUCE_SEMANTIC_DB",
            "BUTTERSAUCE_DATA_DIR",
            "BUTTERSAUCE_ROOT",
            "BUTTERSAUCE_HOME",
        ]
        .into_iter()
        .map(|k| (k, std::env::var_os(k)))
        .collect();

        for k in [
            "BUTTERSAUCE_SEMANTIC_DB",
            "BUTTERSAUCE_DATA_DIR",
            "BUTTERSAUCE_ROOT",
            "BUTTERSAUCE_HOME",
        ] {
            std::env::remove_var(k);
        }
        std::env::set_var("BUTTERSAUCE_ROOT", "/tmp/buttersauce-root-override");
        assert_eq!(
            semantic_db_path(),
            PathBuf::from("/tmp/buttersauce-root-override/data/buttersauce_semantic.db")
        );

        std::env::set_var("BUTTERSAUCE_DATA_DIR", "/tmp/buttersauce-data-override");
        assert_eq!(
            semantic_db_path(),
            PathBuf::from("/tmp/buttersauce-data-override/buttersauce_semantic.db")
        );

        std::env::set_var("BUTTERSAUCE_SEMANTIC_DB", "/tmp/custom-semantic.db");
        assert_eq!(semantic_db_path(), PathBuf::from("/tmp/custom-semantic.db"));

        for (k, v) in saved {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }

    #[test]
    fn vec_extension_resolution_and_health_stats_report_enabled_and_reason() {
        let _guard = match ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let saved_ext = std::env::var_os("BUTTERSAUCE_VEC_EXT");

        let repo_vec = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../vendor/vec0.so");
        assert!(
            repo_vec.exists(),
            "expected vendor/vec0.so at {}",
            repo_vec.display()
        );

        // 1. Explicit BUTTERSAUCE_VEC_EXT resolves cleanly
        std::env::set_var("BUTTERSAUCE_VEC_EXT", &repo_vec);
        let resolved =
            super::resolve_vec_extension_path(&PathBuf::from("/tmp/nonexistent/db.sqlite"));
        assert_eq!(resolved, repo_vec);

        let tmp_dir = std::env::temp_dir().join(format!("buttersauce-vec-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let ok_db = tmp_dir.join("enabled.db");
        let ws_ok = crate::SemanticWorkspace::open_with_vector_extension(&ok_db, Some(&repo_vec))
            .expect("open workspace with real vec0.so");
        let stats_ok = ws_ok.memory_health_stats().expect("stats with vec0");
        assert_eq!(stats_ok["vector_enabled"], serde_json::json!(true));
        assert!(stats_ok["vector_reason"].is_null());

        // 2. Missing extension reports honest vector_enabled=false + non-empty vector_reason
        let missing = tmp_dir.join("missing_vec0.so");
        let off_db = tmp_dir.join("disabled.db");
        let ws_off = crate::SemanticWorkspace::open_with_vector_extension(&off_db, Some(&missing))
            .expect("open workspace without vec0.so");
        let stats_off = ws_off.memory_health_stats().expect("stats without vec0");
        assert_eq!(stats_off["vector_enabled"], serde_json::json!(false));
        assert!(
            stats_off["vector_reason"]
                .as_str()
                .is_some_and(|r| !r.is_empty()),
            "expected explicit vector_reason when vec0.so is missing"
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
        match saved_ext {
            Some(v) => std::env::set_var("BUTTERSAUCE_VEC_EXT", v),
            None => std::env::remove_var("BUTTERSAUCE_VEC_EXT"),
        }
    }

    #[test]
    fn sqlite_vec_019_delete_long_text_metadata_regression() {
        let repo_vec = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../vendor/vec0.so");
        assert!(repo_vec.exists(), "expected vendor/vec0.so");
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory sqlite");
        unsafe {
            conn.load_extension_enable().expect("enable load_extension");
            conn.load_extension(&repo_vec, None::<&str>)
                .expect("load vec0.so");
            conn.load_extension_disable()
                .expect("disable load_extension");
        }
        let ver: String = conn
            .query_row("SELECT vec_version()", [], |r| r.get(0))
            .expect("vec_version()");
        assert!(
            ver.starts_with("v0.1.9"),
            "expected sqlite-vec v0.1.9+, got {ver}"
        );
        conn.execute_batch(
            "CREATE VIRTUAL TABLE vec_meta_test USING vec0(
                embedding float[4],
                +note text
            );",
        )
        .expect("create vec0 table with >12 char text metadata");
        conn.execute(
            "INSERT INTO vec_meta_test(rowid, embedding, note) VALUES (1, '[1.0, 0.0, 0.0, 0.0]', 'long_metadata_string_exceeding_twelve_chars')",
            [],
        )
        .expect("insert row");
        let deleted = conn
            .execute("DELETE FROM vec_meta_test WHERE rowid = 1", [])
            .expect("delete row with >12 char metadata (sqlite-vec #274)");
        assert_eq!(deleted, 1);
        let remaining: i64 = conn
            .query_row("SELECT count(*) FROM vec_meta_test", [], |r| r.get(0))
            .expect("count remaining");
        assert_eq!(remaining, 0);
    }
}
