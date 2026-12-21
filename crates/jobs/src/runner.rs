//! Worker lanes: each lane claims only its job kinds, with its own concurrency (ADR 0008).

use std::sync::Arc;
use std::time::Duration;

use fanfarr_db::{now_ms, repo_jobs};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tracing::Instrument;

use crate::{Context, JobError, dispatch};

const IDLE_POLL: Duration = Duration::from_secs(2);
const LEASE_MS: i64 = 30 * 60 * 1000;
const MAX_ATTEMPTS: i64 = 5;

/// A group of job kinds sharing a concurrency limit.
#[derive(Debug, Clone, Copy)]
pub struct Lane {
    pub name: &'static str,
    pub kinds: &'static [&'static str],
    pub concurrency: usize,
}

/// Default lanes: MusicBrainz work is serialised (rate limit), imports are one at a time.
pub const LANES: [Lane; 5] = [
    Lane {
        name: "metadata",
        kinds: &[crate::kinds::RESOLVE_EDITION],
        concurrency: 1,
    },
    Lane {
        name: "search",
        kinds: &[crate::kinds::SEARCH],
        concurrency: 2,
    },
    Lane {
        name: "download",
        kinds: &[crate::kinds::GRAB, crate::kinds::POLL_DOWNLOADS],
        concurrency: 1,
    },
    Lane {
        name: "youtube",
        kinds: &[crate::kinds::YTDLP_DOWNLOAD],
        concurrency: 2,
    },
    Lane {
        name: "library",
        kinds: &[
            crate::kinds::IMPORT,
            crate::kinds::LIBRARY_SCAN,
            crate::kinds::RENAME,
            crate::kinds::HOUSEKEEPING,
            crate::kinds::HEALTH_CHECK,
            crate::kinds::BACKUP,
            crate::kinds::YTDLP_UPDATE,
            crate::kinds::NOTIFY,
        ],
        concurrency: 1,
    },
];

fn backoff_ms(attempts: i64) -> i64 {
    let exponent = u32::try_from(attempts.clamp(0, 12)).unwrap_or(12);
    (10_000_i64 * 2_i64.pow(exponent)).min(3_600_000)
}

/// Start all lanes. Workers stop claiming when `shutdown` flips to `true`.
pub async fn spawn(
    ctx: Arc<Context>,
    lanes: &[Lane],
    shutdown: watch::Receiver<bool>,
) -> JoinSet<()> {
    match repo_jobs::requeue_interrupted(&ctx.db).await {
        Ok(0) => {}
        Ok(n) => tracing::info!(
            jobs = n,
            "requeued jobs interrupted by the previous shutdown"
        ),
        Err(error) => tracing::error!(%error, "cannot requeue interrupted jobs"),
    }
    let mut set = JoinSet::new();
    for lane in lanes {
        for worker in 0..lane.concurrency {
            set.spawn(work(Arc::clone(&ctx), *lane, worker, shutdown.clone()));
        }
    }
    set
}

async fn work(ctx: Arc<Context>, lane: Lane, worker: usize, mut shutdown: watch::Receiver<bool>) {
    let wake = ctx.queue.waker();
    loop {
        if *shutdown.borrow() {
            break;
        }
        let job = match repo_jobs::claim(&ctx.db, lane.kinds, LEASE_MS).await {
            Ok(job) => job,
            Err(error) => {
                tracing::error!(%error, lane = lane.name, "cannot claim job");
                None
            }
        };
        let Some(job) = job else {
            tokio::select! {
                () = wake.notified() => {}
                () = tokio::time::sleep(IDLE_POLL) => {}
                _ = shutdown.changed() => {}
            }
            continue;
        };

        let span =
            tracing::info_span!("job", id = job.id, kind = %job.kind, lane = lane.name, worker);
        run_one(&ctx, job).instrument(span).await;
    }
}

async fn run_one(ctx: &Arc<Context>, job: repo_jobs::JobRow) {
    let payload: serde_json::Value = serde_json::from_str(&job.payload_json).unwrap_or_default();
    let recorded = match dispatch(ctx, &job.kind, payload).await {
        Ok(()) => repo_jobs::complete(&ctx.db, job.id).await,
        Err(JobError::Retry(message)) if job.attempts < MAX_ATTEMPTS => {
            tracing::warn!(error = %message, attempts = job.attempts, "job failed, will retry");
            repo_jobs::fail(
                &ctx.db,
                job.id,
                &message,
                Some(now_ms() + backoff_ms(job.attempts)),
            )
            .await
        }
        Err(error) => {
            tracing::error!(%error, attempts = job.attempts, "job failed permanently");
            repo_jobs::fail(&ctx.db, job.id, &error.to_string(), None).await
        }
    };
    if let Err(error) = recorded {
        tracing::error!(%error, "cannot record job outcome");
    }
}

#[cfg(test)]
mod tests {
    use super::backoff_ms;

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff_ms(1), 20_000);
        assert!(backoff_ms(3) > backoff_ms(2));
        assert_eq!(backoff_ms(50), 3_600_000);
    }
}
