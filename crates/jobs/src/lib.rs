//! Job queue backed by the `jobs` table, worker lanes, scheduler and the acquisition pipeline
//! (resolve edition → search → grab → download → import). See ADR 0005-0008.

pub mod acquisition;
pub mod clients;
pub mod downloads;
mod events;
pub mod library;
pub mod maintenance;
mod queue;
pub mod requests;
mod resolve;
pub mod runner;

use fanfarr_db::Database;
use fanfarr_metadata::{MetadataError, MusicBrainz};
use serde::de::DeserializeOwned;

pub use events::{Event, EventBus};
pub use queue::Queue;

/// Job kind identifiers stored in `jobs.kind`.
pub mod kinds {
    pub const RESOLVE_EDITION: &str = "resolve_edition";
    pub const SEARCH: &str = "search";
    pub const GRAB: &str = "grab";
    pub const YTDLP_DOWNLOAD: &str = "ytdlp_download";
    pub const POLL_DOWNLOADS: &str = "poll_downloads";
    pub const IMPORT: &str = "import";
    pub const LIBRARY_SCAN: &str = "library_scan";
    pub const RENAME: &str = "rename";
    pub const HOUSEKEEPING: &str = "housekeeping";
    pub const HEALTH_CHECK: &str = "health_check";
    pub const BACKUP: &str = "backup";
    pub const YTDLP_UPDATE: &str = "ytdlp_update";
    pub const NOTIFY: &str = "notify";
}

/// Everything a job handler needs.
#[derive(Debug)]
pub struct Context {
    pub db: Database,
    pub musicbrainz: MusicBrainz,
    pub queue: Queue,
    pub events: EventBus,
    pub acquisition: clients::Acquisition,
}

/// How a job failed.
#[derive(Debug, thiserror::Error)]
pub enum JobError {
    /// Transient (network, busy database): retried with backoff.
    #[error("{0}")]
    Retry(String),
    /// Permanent (bad input, missing entity): not retried.
    #[error("{0}")]
    Fatal(String),
}

impl From<fanfarr_db::DbError> for JobError {
    fn from(error: fanfarr_db::DbError) -> Self {
        Self::Retry(error.to_string())
    }
}

impl From<MetadataError> for JobError {
    fn from(error: MetadataError) -> Self {
        match error {
            MetadataError::NotFound | MetadataError::Decode(_) => Self::Fatal(error.to_string()),
            _ => Self::Retry(error.to_string()),
        }
    }
}

fn payload<T: DeserializeOwned>(value: serde_json::Value) -> Result<T, JobError> {
    serde_json::from_value(value).map_err(|e| JobError::Fatal(format!("invalid job payload: {e}")))
}

/// Run one job.
pub(crate) async fn dispatch(
    ctx: &std::sync::Arc<Context>,
    kind: &str,
    value: serde_json::Value,
) -> Result<(), JobError> {
    match kind {
        kinds::RESOLVE_EDITION => resolve::run(ctx, payload(value)?).await,
        kinds::SEARCH => acquisition::search(ctx, payload(value)?).await,
        kinds::POLL_DOWNLOADS => downloads::poll(ctx, payload(value)?).await,
        kinds::IMPORT => library::import(ctx, payload(value)?).await,
        kinds::LIBRARY_SCAN => library::scan(ctx, payload(value)?).await,
        kinds::RENAME => library::rename(ctx, payload(value)?).await,
        kinds::HEALTH_CHECK => maintenance::health_check(ctx, payload(value)?).await,
        kinds::HOUSEKEEPING => maintenance::housekeeping(ctx, payload(value)?).await,
        kinds::BACKUP => maintenance::backup(ctx, payload(value)?).await,
        kinds::YTDLP_UPDATE => maintenance::ytdlp_update(ctx, payload(value)?).await,
        kinds::NOTIFY => maintenance::notify(ctx, payload(value)?).await,
        kinds::YTDLP_DOWNLOAD => {
            downloads::ytdlp(std::sync::Arc::clone(ctx), payload(value)?).await
        }
        other => Err(JobError::Fatal(format!(
            "no handler for job kind {other:?}"
        ))),
    }
}
