use std::sync::Arc;

use buttersauce_blackboard::Blackboard;
use buttersauce_omniscience::graph::GraphError;
use buttersauce_omniscience::{SemanticRecord, SemanticWorkspace};
use serde_json::Value;

pub(crate) fn workspace() -> Result<Arc<SemanticWorkspace>, String> {
    buttersauce_omniscience::shared_workspace().map_err(|error| error.to_string())
}

pub(crate) async fn record_intent(
    bb: &Blackboard,
    workspace: &SemanticWorkspace,
    domain: &str,
    payload: &Value,
    source: &str,
) -> Result<SemanticRecord, GraphError> {
    workspace
        .record_intent_and_notify(bb, domain, payload, source)
        .await
}

pub(crate) async fn record(
    bb: &Blackboard,
    workspace: &SemanticWorkspace,
    domain: &str,
    payload: &Value,
    source: &str,
    request_cursor: Option<i64>,
) -> Result<SemanticRecord, GraphError> {
    let mut metadata = payload.clone();
    if !metadata.is_object() {
        metadata = serde_json::json!({"value": metadata});
    }
    if let Some(request_cursor) = request_cursor {
        metadata
            .as_object_mut()
            .ok_or_else(|| GraphError::Msg("semantic metadata must be an object".into()))?
            .insert("request_cursor".into(), Value::from(request_cursor));
    }
    let content =
        serde_json::to_string(&metadata).map_err(|error| GraphError::Msg(error.to_string()))?;
    workspace
        .insert_record_and_notify(bb, domain, &content, source, &metadata)
        .await
}
