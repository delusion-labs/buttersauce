use std::time::Duration;

use rusqlite::{params, Connection};

use super::search::blend_rrf_hits;
use super::*;

#[test]
fn migrates_legacy_episode_schema_into_the_authoritative_nodes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("buttersauce_semantic.db");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE episodes (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               kind TEXT NOT NULL,
               title TEXT NOT NULL,
               body TEXT NOT NULL,
               meta TEXT NOT NULL DEFAULT '{}',
               created_at TEXT NOT NULL DEFAULT (datetime('now'))
             );
             CREATE TABLE semantic_changes (
               cursor INTEGER PRIMARY KEY AUTOINCREMENT,
               record_id INTEGER NOT NULL REFERENCES episodes(id),
               created_at INTEGER NOT NULL
             );
             CREATE TRIGGER episodes_change_ai AFTER INSERT ON episodes BEGIN
               INSERT INTO semantic_changes(record_id, created_at)
               VALUES (new.id, CAST(strftime('%s', new.created_at) AS INTEGER));
             END;
             INSERT INTO episodes(kind, title, body, meta, created_at)
             VALUES ('task', 'pump repair', 'replaced the impeller', '{\"room\":\"shop\"}', '2025-01-02 03:04:05');",
        )
        .unwrap();
    }

    let workspace = SemanticWorkspace::open_with_vector_extension(&path, None).unwrap();
    let results = workspace.search_records("impeller", 5).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].title, "pump repair");
    assert_eq!(results[0].content, "replaced the impeller");
    assert_eq!(results[0].metadata["room"], "shop");
    assert_eq!(results[0].created_at, 1_735_787_045);
    assert!(matches!(
        workspace.vector_status(),
        VectorStatus::Unavailable { .. }
    ));

    let reopened = SemanticWorkspace::open_with_vector_extension(&path, None).unwrap();
    assert_eq!(reopened.changes_since(0, 10).unwrap().len(), 1);
    assert_eq!(reopened.search_records("impeller", 5).unwrap().len(), 1);
}

#[test]
fn schema_sets_version_and_composite_indexes() {
    let dir = tempfile::tempdir().unwrap();
    let ws =
        SemanticWorkspace::open_with_vector_extension(dir.path().join("s.sqlite"), None).unwrap();
    let conn = ws.conn.lock().unwrap();
    let uv: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert!(
        uv >= schema::SCHEMA_VERSION,
        "expected user_version >= 2, got {uv}"
    );
    let idx_nodes: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='idx_semantic_nodes_domain_created_id')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let idx_changes: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='idx_semantic_changes_record_cursor')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(idx_nodes, "missing idx_semantic_nodes_domain_created_id");
    assert!(idx_changes, "missing idx_semantic_changes_record_cursor");
}

#[test]
fn blend_rrf_hits_prefers_dual_modality_matches() {
    let mk = |id: i64, title: &str| SemanticRecord {
        id,
        cursor: id,
        domain: "fact".into(),
        title: title.into(),
        content: title.into(),
        source: "test".into(),
        metadata: serde_json::json!({}),
        created_at: 1000,
    };
    let fts = vec![mk(1, "fts only"), mk(2, "dual hit")];
    let vecs = vec![(mk(3, "vec only"), 0.1), (mk(2, "dual hit"), 0.2)];
    let fused = blend_rrf_hits(fts, vecs, 3);
    assert_eq!(fused.len(), 3);
    assert_eq!(fused[0].record.id, 2);
    assert_eq!(fused[0].via, "fts5+vec0");
    assert!(fused[0].score > fused[1].score);
}

#[test]
fn durable_consumer_cursor_is_monotonic_and_keeps_unprocessed_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("semantic.sqlite");
    let reader = SemanticWorkspace::open_with_vector_extension(&path, None).unwrap();
    let writer = SemanticWorkspace::open_with_vector_extension(&path, None).unwrap();
    let first = writer
        .insert_record(
            "intent",
            "first durable intent",
            "test",
            &serde_json::json!({}),
        )
        .unwrap();
    let second = writer
        .insert_record(
            "intent",
            "second durable intent",
            "test",
            &serde_json::json!({}),
        )
        .unwrap();

    let pending = reader.pending_changes("planner", 10).unwrap();
    assert_eq!(pending.len(), 2);
    reader
        .advance_consumer_cursor("planner", first.cursor)
        .unwrap();
    let remaining = reader.pending_changes("planner", 10).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].cursor, second.cursor);
    assert!(reader
        .advance_consumer_cursor("planner", first.cursor - 1)
        .is_err());
    assert!(reader
        .advance_consumer_cursor("planner", second.cursor + 1)
        .is_err());
}

#[test]
fn claiming_a_change_commits_status_and_cursor_together() {
    let dir = tempfile::tempdir().unwrap();
    let workspace =
        SemanticWorkspace::open_with_vector_extension(dir.path().join("semantic.sqlite"), None)
            .unwrap();
    let intent = workspace
        .record_intent("dag_goal", &serde_json::json!({"goal": "test"}), "test")
        .unwrap();

    let claimed = workspace
        .claim_change(
            "planner",
            intent.cursor,
            "dag_goal_started",
            "test goal",
            "planner",
            &serde_json::json!({"request_cursor": intent.cursor}),
        )
        .unwrap();

    assert_eq!(workspace.consumer_cursor("planner").unwrap(), intent.cursor);
    assert_eq!(claimed.domain, "dag_goal_started");
    assert_eq!(
        workspace
            .changes_since(intent.cursor, 10)
            .unwrap()
            .first()
            .unwrap()
            .record
            .id,
        claimed.id
    );
    assert!(workspace
        .claim_change(
            "planner",
            intent.cursor,
            "dag_goal_started",
            "duplicate",
            "planner",
            &serde_json::json!({}),
        )
        .is_err());
}

#[test]
fn unavailable_vector_search_fails_explicitly() {
    let dir = tempfile::tempdir().unwrap();
    let workspace =
        SemanticWorkspace::open_with_vector_extension(dir.path().join("semantic.sqlite"), None)
            .unwrap();
    let error = workspace.search_vectors(&vec![0.0; 768], 5).unwrap_err();
    assert!(error.to_string().contains("sqlite-vec is unavailable"));
    assert_eq!(
        workspace
            .search_hybrid("durable fact", None, 5)
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn triple_and_neighbors() {
    let dir = tempfile::tempdir().unwrap();
    let g = KnowledgeGraph::open(dir.path().join("g.sqlite")).unwrap();
    g.upsert_triple(&Triple {
        from_kind: "project".into(),
        from_label: "CANONE".into(),
        relation: "fixes".into(),
        to_kind: "issue".into(),
        to_label: "memory-leak".into(),
        source: "test".into(),
        meta: serde_json::json!({"commit": "abc123"}),
    })
    .unwrap();
    let n = g.neighbors("CANONE", Some("fixes"), 5).unwrap();
    assert_eq!(n.len(), 1);
    assert_eq!(n[0]["to_label"], "memory-leak");
}

#[test]
fn failed_triple_insert_rolls_back_both_entities() {
    let dir = tempfile::tempdir().unwrap();
    let graph = SemanticWorkspace::open(dir.path().join("graph.sqlite")).unwrap();
    {
        let conn = graph.conn.lock().unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_pilot_edge
             BEFORE INSERT ON edges
             WHEN NEW.relation = 'pilot_reject'
             BEGIN
               SELECT RAISE(ABORT, 'injected edge failure');
             END;",
        )
        .unwrap();
    }

    let result = graph.upsert_triple(&Triple {
        from_kind: "fact".into(),
        from_label: "pilot-source".into(),
        relation: "pilot_reject".into(),
        to_kind: "fact".into(),
        to_label: "pilot-target".into(),
        source: "pilot".into(),
        meta: serde_json::json!({}),
    });

    assert!(result.is_err());
    let stats = graph.stats().unwrap();
    assert_eq!(stats["entities"], 0);
    assert_eq!(stats["edges"], 0);
}

#[test]
fn coupled_record_and_triple_insert_rolls_back_together() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = SemanticWorkspace::open(dir.path().join("coupled.sqlite")).unwrap();
    {
        let conn = workspace.conn.lock().unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_coupled_edge
             BEFORE INSERT ON edges
             WHEN NEW.relation = 'pilot_reject'
             BEGIN
               SELECT RAISE(ABORT, 'injected coupled edge failure');
             END;",
        )
        .unwrap();
    }

    let result = workspace.insert_record_with_triple(
        "fact",
        "coupled-fact",
        "coupled fact content",
        "pilot",
        &serde_json::json!({"pilot": true}),
        &Triple {
            from_kind: "fact".into(),
            from_label: "coupled-source".into(),
            relation: "pilot_reject".into(),
            to_kind: "fact".into(),
            to_label: "coupled-fact".into(),
            source: "pilot".into(),
            meta: serde_json::json!({}),
        },
    );

    assert!(result.is_err());
    assert_eq!(workspace.list_domain("fact", 10).unwrap().len(), 0);
    assert_eq!(workspace.stats().unwrap()["entities"], 0);
    assert_eq!(workspace.stats().unwrap()["edges"], 0);
    assert_eq!(workspace.changes_since(0, 10).unwrap().len(), 0);
}

#[test]
fn semantic_records_are_durable_searchable_and_cursor_ordered() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("semantic.sqlite");
    let workspace = SemanticWorkspace::open(&path).unwrap();
    let first = workspace
        .insert_record(
            "observation",
            "The north workshop has a leaking pipe",
            "test",
            &serde_json::json!({"room": "north"}),
        )
        .unwrap();
    let second = workspace
        .insert_record(
            "intent",
            "Inspect the workshop plumbing",
            "test",
            &serde_json::json!({"priority": 2}),
        )
        .unwrap();

    assert!(second.cursor > first.cursor);
    assert_eq!(workspace.changes_since(first.cursor, 10).unwrap().len(), 1);
    assert_eq!(
        workspace.search_records("leaking pipe", 10).unwrap()[0].id,
        first.id
    );

    let reopened = SemanticWorkspace::open(path).unwrap();
    assert_eq!(reopened.cursor().unwrap(), second.cursor);
    assert_eq!(reopened.changes_since(0, 10).unwrap().len(), 2);
}

#[test]
fn semantic_intents_are_namespaced_and_preserve_the_original_kind() {
    let dir = tempfile::tempdir().unwrap();
    let workspace =
        SemanticWorkspace::open_with_vector_extension(dir.path().join("semantic.sqlite"), None)
            .unwrap();
    let intent = workspace
        .record_intent(
            "memory_query",
            &serde_json::json!({"query": "pump repair"}),
            "test-client",
        )
        .unwrap();

    assert_eq!(intent.domain, "intent/memory_query");
    assert_eq!(intent.content, "pump repair");
    assert_eq!(intent.source, "test-client");
    assert_eq!(intent.metadata["intent_kind"], "memory_query");
    assert_eq!(
        workspace
            .pending_changes("memory-curator", 10)
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn cursor_poll_observes_commits_from_another_connection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("semantic.sqlite");
    let reader = SemanticWorkspace::open(&path).unwrap();
    let writer = SemanticWorkspace::open(&path).unwrap();
    writer
        .insert_record(
            "observation",
            "A new durable fact",
            "test-writer",
            &serde_json::json!({}),
        )
        .unwrap();

    let changes = reader
        .wait_for_changes(0, Duration::from_millis(10))
        .await
        .unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].record.content, "A new durable fact");
}

#[test]
fn legacy_graph_import_is_idempotent_and_preserves_edges() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("legacy-graph.sqlite");
    let legacy = SemanticWorkspace::open(&legacy_path).unwrap();
    legacy
        .upsert_triple(&Triple {
            from_kind: "room".into(),
            from_label: "workshop".into(),
            relation: "contains".into(),
            to_kind: "fixture".into(),
            to_label: "sink".into(),
            source: "legacy".into(),
            meta: serde_json::json!({"state": "leaking"}),
        })
        .unwrap();
    drop(legacy);

    let target = SemanticWorkspace::open(dir.path().join("buttersauce_semantic.db")).unwrap();
    assert!(target.import_legacy_graph(&legacy_path).unwrap());
    assert!(!target.import_legacy_graph(&legacy_path).unwrap());
    let neighbors = target.neighbors("workshop", Some("contains"), 10).unwrap();
    assert_eq!(neighbors.len(), 1);
    assert_eq!(neighbors[0]["to_label"], "sink");
}

#[test]
fn prune_telemetry_domains_caps_noisy_rows_and_keeps_durable() {
    let Ok(dir) = tempfile::tempdir() else {
        panic!("tempdir failed");
    };
    let Ok(ws) = SemanticWorkspace::open(dir.path().join("prune.db")) else {
        panic!("open workspace failed");
    };
    for idx in 0..8 {
        if let Err(err) = ws.insert_node_with_title(
            "sense_browser",
            &format!("tab-{idx}"),
            &format!("https://example.com/{idx}"),
            "sense",
            &serde_json::json!({}),
        ) {
            panic!("insert telemetry failed: {err}");
        }
    }
    if let Err(err) = ws.insert_node_with_title(
        "fact",
        "durable fact",
        "must never be pruned by telemetry retention",
        "test",
        &serde_json::json!({}),
    ) {
        panic!("insert durable fact failed: {err}");
    }

    let Ok(deleted) = ws.prune_telemetry_domains(3) else {
        panic!("prune failed");
    };
    assert_eq!(deleted, 5);
    let Ok(rem_telemetry) = ws.list_domain("sense_browser", 20) else {
        panic!("list_domain failed");
    };
    assert_eq!(rem_telemetry.len(), 3);
    let Ok(rem_facts) = ws.list_domain("fact", 20) else {
        panic!("list_domain fact failed");
    };
    assert_eq!(rem_facts.len(), 1);
}

#[test]
fn query_related_graph_matches_keywords_without_duplicates() {
    let Ok(dir) = tempfile::tempdir() else {
        panic!("tempdir failed");
    };
    let Ok(ws) = SemanticWorkspace::open(dir.path().join("kg.db")) else {
        panic!("open workspace failed");
    };
    if let Err(err) = ws.upsert_triple(&Triple {
        from_kind: "repo".into(),
        from_label: "buttersauce-hive".into(),
        relation: "uses".into(),
        to_kind: "storage".into(),
        to_label: "sqlite-vec".into(),
        source: "code".into(),
        meta: serde_json::json!({}),
    }) {
        panic!("upsert_triple failed: {err}");
    }
    let Ok(hits) = ws.query_related_graph("How does sqlite-vec work in hive?", 5) else {
        panic!("query_related_graph failed");
    };
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["to_label"], "sqlite-vec");
}

#[test]
fn prune_telemetry_domains_reclaims_orphaned_changes_despite_stale_consumer() {
    let Ok(dir) = tempfile::tempdir() else {
        panic!("tempdir failed");
    };
    let Ok(ws) = SemanticWorkspace::open(dir.path().join("prune_changes.db")) else {
        panic!("open workspace failed");
    };
    {
        let Ok(mut conn) = ws.conn.lock() else {
            panic!("lock conn failed");
        };
        let Ok(tx) = conn.transaction() else {
            panic!("tx failed");
        };
        for idx in 0..2_500 {
            if let Err(err) = tx.execute(
                "INSERT INTO semantic_nodes(domain, title, content, source, metadata, created_at)
                 VALUES ('mesh_scan', ?1, 'scan payload', 'mesh', '{}', 1000)",
                params![format!("scan-{idx}")],
            ) {
                panic!("insert failed: {err}");
            }
        }
        if let Err(err) = tx.execute(
            "INSERT INTO semantic_consumer_cursors(consumer, cursor, updated_at)
             VALUES ('omniscience-integration-test', 1, 100)",
            [],
        ) {
            panic!("insert stale cursor failed: {err}");
        }
        if let Err(err) = tx.commit() {
            panic!("commit failed: {err}");
        }
    }
    let Ok(before) = ws.memory_health_stats() else {
        panic!("stats failed");
    };
    assert_eq!(before["semantic_changes_count"], 2_500);

    let Ok(deleted) = ws.prune_telemetry_domains(5) else {
        panic!("prune failed");
    };
    assert_eq!(deleted, 2_495);

    let Ok(after) = ws.memory_health_stats() else {
        panic!("after stats failed");
    };
    let rem_changes = after["semantic_changes_count"].as_i64().unwrap_or(99_999);
    assert!(
        rem_changes <= 2_005,
        "expected dead semantic_changes to reclaim past tail floor 2000 despite stale test cursor, got {rem_changes}"
    );
}

#[test]
fn memory_health_stats_counts_only_durable_vectors_for_coverage() {
    let repo_vec = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../vendor/vec0.so");
    assert!(repo_vec.exists(), "expected vendor/vec0.so");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("durable_vec_coverage.db");
    let ws = SemanticWorkspace::open_with_vector_extension(&path, Some(&repo_vec))
        .expect("open workspace with vec0.so");
    let encoded = serde_json::to_string(&vec![0.1_f32; 768]).expect("encode embedding");
    {
        let conn = ws.conn.lock().expect("conn lock");
        conn.execute(
            "INSERT INTO semantic_nodes(id, domain, title, content, source, metadata, created_at)
             VALUES (1, 'fact', 'durable-1', 'embedded durable node', 'test', '{}', 1000)",
            [],
        )
        .expect("insert durable 1");
        conn.execute(
            "INSERT INTO semantic_nodes(id, domain, title, content, source, metadata, created_at)
             VALUES (2, 'episode', 'durable-2', 'unembedded durable node', 'test', '{}', 1001)",
            [],
        )
        .expect("insert durable 2");
        conn.execute(
            "INSERT INTO semantic_nodes(id, domain, title, content, source, metadata, created_at)
             VALUES (3, 'mesh_scan', 'noisy-1', 'embedded non-durable telemetry', 'mesh', '{}', 1002)",
            [],
        )
        .expect("insert non-durable");
        conn.execute(
            "INSERT INTO semantic_node_vec(rowid, embedding) VALUES (1, ?1)",
            params![encoded],
        )
        .expect("insert durable vector");
        conn.execute(
            "INSERT INTO semantic_node_vec(rowid, embedding) VALUES (3, ?1)",
            params![encoded],
        )
        .expect("insert non-durable vector");
    }

    let stats = ws.memory_health_stats().expect("memory_health_stats");
    assert_eq!(stats["semantic_nodes_count"], 3);
    assert_eq!(stats["durable_nodes_count"], 2);
    assert_eq!(stats["vector_count"], 1);
    assert_eq!(stats["vector_coverage_pct"], 50.0);
}

#[test]
fn memory_health_stats_propagates_vector_query_errors() {
    let repo_vec = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../vendor/vec0.so");
    assert!(repo_vec.exists(), "expected vendor/vec0.so");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("broken_vec_table.db");
    let ws = SemanticWorkspace::open_with_vector_extension(&path, Some(&repo_vec))
        .expect("open workspace with vec0.so");
    {
        let conn = ws.conn.lock().expect("conn lock");
        conn.execute_batch("DROP TABLE semantic_node_vec;")
            .expect("drop semantic_node_vec");
    }

    let err = ws
        .memory_health_stats()
        .expect_err("expected missing vector table to fail instead of returning 0");
    assert!(
        err.to_string().contains("semantic_node_vec_rowids"),
        "expected sqlite error referencing semantic_node_vec_rowids, got: {err}"
    );
}
