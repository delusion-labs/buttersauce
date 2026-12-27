//! Wire buttersauce-omniscience into the hive supervisor.

use std::sync::Arc;

use buttersauce_blackboard::Blackboard;
use buttersauce_omniscience::bus::{run_omniscience_bus, OmniRuntime};
use tracing::{info, warn};

use crate::config::SharedConfig;

pub fn spawn_omniscience(bb: Arc<Blackboard>, cfg: SharedConfig) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let graph_path = cfg.read().paths.memory_db.clone();
        let graph = match buttersauce_omniscience::shared_workspace() {
            Ok(g) => g,
            Err(e) => {
                warn!(error = %e, "omniscience graph open failed");
                return;
            }
        };
        if graph.path() != graph_path {
            warn!(
                configured = %graph_path.display(),
                opened = %graph.path().display(),
                "omniscience workspace path does not match hive configuration"
            );
            return;
        }
        let legacy_graph = graph_path
            .parent()
            .map(|data| data.join("graph/knowledge.sqlite"));
        if let Some(legacy_graph) = legacy_graph.filter(|path| path.exists()) {
            match graph.import_legacy_graph(&legacy_graph) {
                Ok(true) => info!(path = %legacy_graph.display(), "imported legacy graph"),
                Ok(false) => {}
                Err(error) => {
                    warn!(%error, "legacy graph import failed");
                    return;
                }
            }
        }
        let watch = cfg.read().paths.watch.clone();
        let mqtt = std::env::var("BUTTERSAUCE_MQTT_BROKER").ok().map(|h| {
            let port = std::env::var("BUTTERSAUCE_MQTT_PORT")
                .ok()
                .and_then(|p| p.parse().ok())
                .unwrap_or(1883u16);
            (h, port)
        });
        let rt = Arc::new(OmniRuntime {
            graph,
            watch_roots: watch,
            mesh_mqtt: mqtt,
        });
        run_omniscience_bus(bb, rt).await;
    })
}
