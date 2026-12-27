//! Integration test against live buttersauce-hive.
//! Run on a provisioned workstation with Hive using the configured semantic database:
//! `cargo test -p buttersauce-omniscience --test integration_bus -- --ignored --nocapture`

use std::time::{Duration, Instant};

use buttersauce_omniscience::{semantic_db_path, SemanticWorkspace};

#[tokio::test]
#[ignore = "requires a live buttersauce-hive semantic consumer"]
async fn live_graph_store_when_hive_up() {
    let path = std::env::var_os("BUTTERSAUCE_SEMANTIC_DB")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(semantic_db_path);
    let workspace = SemanticWorkspace::open(&path).expect("open semantic workspace");
    let consumer = "omniscience-integration-test";
    workspace
        .advance_consumer_cursor(consumer, workspace.cursor().expect("read cursor"))
        .expect("initialize test cursor");

    let intent = workspace
        .record_intent(
            "graph_store",
            &serde_json::json!({
                "from": "itest",
                "to": "hive",
                "relation": "probes"
            }),
            "integration-test",
        )
        .expect("record graph intent");

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let changes = workspace
            .pending_changes(consumer, 100)
            .expect("poll durable semantic changes");
        for change in changes {
            let matched = change.record.domain == "graph_stored"
                && change.record.metadata["request_cursor"] == intent.cursor;
            workspace
                .advance_consumer_cursor(consumer, change.cursor)
                .expect("advance test cursor");
            if matched {
                assert!(change.record.metadata["edge_id"].as_i64().is_some());
                return;
            }
        }
        assert!(
            Instant::now() < deadline,
            "Hive did not persist a graph_stored response for cursor {}",
            intent.cursor
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
