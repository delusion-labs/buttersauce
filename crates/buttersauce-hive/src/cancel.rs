//! Mid-flight task cancel — Deck / bus can kill agy children within kill_on_drop window.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::{oneshot, Mutex};
use tracing::info;

#[derive(Default)]
pub struct CancelRegistry {
    inner: Mutex<HashMap<String, oneshot::Sender<()>>>,
}

impl CancelRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub async fn register(&self, task_id: &str) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        let mut g = self.inner.lock().await;
        if let Some(old) = g.insert(task_id.to_string(), tx) {
            if old.send(()).is_err() {
                tracing::debug!(task_id, "previous cancel receiver already dropped");
            }
        }
        rx
    }

    pub async fn cancel(&self, task_id: &str) -> bool {
        let mut g = self.inner.lock().await;
        if let Some(tx) = g.remove(task_id) {
            if tx.send(()).is_err() {
                tracing::debug!(task_id, "cancel receiver already dropped");
            }
            info!(task_id, "cancel signalled");
            true
        } else {
            false
        }
    }

    pub async fn done(&self, task_id: &str) {
        let mut g = self.inner.lock().await;
        g.remove(task_id);
    }
}
