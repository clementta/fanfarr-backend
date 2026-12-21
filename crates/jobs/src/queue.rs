use std::sync::Arc;

use fanfarr_db::{Database, DbError, now_ms, repo_jobs};
use serde::Serialize;
use tokio::sync::Notify;

/// Enqueue side of the job queue. Wakes idle workers immediately.
#[derive(Debug, Clone)]
pub struct Queue {
    db: Database,
    wake: Arc<Notify>,
}

impl Queue {
    pub fn new(db: Database) -> Self {
        Self {
            db,
            wake: Arc::new(Notify::new()),
        }
    }

    pub(crate) fn waker(&self) -> Arc<Notify> {
        Arc::clone(&self.wake)
    }

    /// Enqueue `kind` now, unless an identical job is already pending or running.
    pub async fn push(&self, kind: &str, payload: &impl Serialize) -> Result<(), DbError> {
        self.push_at(kind, payload, now_ms()).await
    }

    pub async fn push_at(
        &self,
        kind: &str,
        payload: &impl Serialize,
        run_at: i64,
    ) -> Result<(), DbError> {
        let payload = serde_json::to_value(payload)?;
        if !repo_jobs::exists_active(&self.db, kind, &payload).await? {
            repo_jobs::enqueue(&self.db, kind, &payload, run_at).await?;
            self.wake.notify_waiters();
        }
        Ok(())
    }

    /// Enqueue unless an identical job is already *pending*: for periodic work that
    /// reschedules itself while running (download polling).
    pub async fn schedule(
        &self,
        kind: &str,
        payload: &impl Serialize,
        run_at: i64,
    ) -> Result<(), DbError> {
        let payload = serde_json::to_value(payload)?;
        if !repo_jobs::exists_pending(&self.db, kind, &payload).await? {
            repo_jobs::enqueue(&self.db, kind, &payload, run_at).await?;
            self.wake.notify_waiters();
        }
        Ok(())
    }
}
