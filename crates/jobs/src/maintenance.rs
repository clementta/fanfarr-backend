//! Periodic maintenance (ADR 0016): health checks, housekeeping, database backup, yt-dlp
//! self-update, notifications and the scheduler that enqueues them.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fanfarr_db::{now_ms, repo_acquisition, repo_auth, repo_jobs, repo_library, repo_requests};
use fanfarr_providers::{Notification, NotifierSettings};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::acquisition::Search;
use crate::{Context, Event, JobError, clients, kinds, library};

const HOUR_MS: i64 = 3_600_000;
/// Warn when a library root has less free space than this.
const LOW_SPACE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const BACKUPS_KEPT: usize = 7;

/// Periodic jobs: (kind, interval).
pub const SCHEDULE: &[(&str, i64)] = &[
    (kinds::HEALTH_CHECK, HOUR_MS / 4),
    (kinds::HOUSEKEEPING, 6 * HOUR_MS),
    (kinds::BACKUP, 24 * HOUR_MS),
    (kinds::YTDLP_UPDATE, 24 * HOUR_MS),
    (kinds::LIBRARY_SCAN, 24 * HOUR_MS),
];

/// Empty payload of periodic jobs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Periodic {}

/// Enqueue every periodic job whose interval has elapsed, then check again every minute.
/// The last run time is kept in settings so restarts do not reset the clock.
pub fn spawn_scheduler(
    ctx: Arc<Context>,
    mut shutdown: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if let Err(error) = tick(&ctx).await {
                tracing::warn!(%error, "scheduler tick failed");
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(60)) => {}
                _ = shutdown.changed() => return,
            }
        }
    })
}

/// One scheduler pass.
///
/// # Errors
///
/// Database failure.
pub async fn tick(ctx: &Context) -> Result<(), fanfarr_db::DbError> {
    let now = now_ms();
    for (kind, interval) in SCHEDULE {
        let key = format!("schedule.last.{kind}");
        let last = ctx
            .db
            .settings()
            .get(&key)
            .await?
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        if now - last >= *interval {
            ctx.queue.schedule(kind, &Periodic {}, now).await?;
            ctx.db.settings().set(&key, &serde_json::json!(now)).await?;
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ health

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Warning,
    Error,
}

/// One failed check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthIssue {
    /// Stable identifier, e.g. `root_folder`, `indexer`.
    pub source: String,
    pub severity: Severity,
    pub message: String,
}

fn issue(source: &str, severity: Severity, message: impl Into<String>) -> HealthIssue {
    HealthIssue {
        source: source.into(),
        severity,
        message: message.into(),
    }
}

/// Current health issues (empty when everything is fine).
pub fn health(ctx: &Context) -> Vec<HealthIssue> {
    ctx.acquisition
        .health
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

pub(crate) async fn health_check(ctx: &Context, _: Periodic) -> Result<(), JobError> {
    let mut issues = Vec::new();
    check_storage(ctx, &mut issues).await?;
    check_providers(ctx, &mut issues).await?;
    if let Err(e) = ctx.acquisition.ytdlp.version().await {
        issues.push(issue(
            "ytdlp",
            Severity::Error,
            format!("yt-dlp does not run: {e}"),
        ));
    }
    let mb = format!("{}/ws/2/", ctx.musicbrainz.base_url());
    if ctx.acquisition.http.head(&mb).send().await.is_err() {
        issues.push(issue(
            "musicbrainz",
            Severity::Error,
            format!(
                "MusicBrainz is unreachable at {}",
                ctx.musicbrainz.base_url()
            ),
        ));
    }
    let changed = {
        let mut current = ctx
            .acquisition
            .health
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = *current != issues;
        *current = issues;
        changed
    };
    if changed {
        ctx.events.publish(Event::HealthUpdated);
    }
    Ok(())
}

async fn check_storage(ctx: &Context, issues: &mut Vec<HealthIssue>) -> Result<(), JobError> {
    let roots = repo_library::root_folders(&ctx.db).await?;
    if roots.is_empty() {
        issues.push(issue(
            "root_folder",
            Severity::Warning,
            "No library root folder: imports wait until one is added in Settings",
        ));
    }
    let retag = library::settings(ctx).await?.retag;
    let downloads = ctx.acquisition.download_dir.clone();
    for root in roots {
        let path = PathBuf::from(&root.path);
        let downloads = downloads.clone();
        let result = tokio::task::spawn_blocking(move || {
            if !path.is_dir() {
                return (false, None, true);
            }
            let free = fs4::available_space(&path).ok();
            let same = !downloads.exists()
                || fanfarr_library::place::same_filesystem(&downloads, &path).unwrap_or(false);
            (true, free, same)
        })
        .await
        .map_err(|e| JobError::Retry(e.to_string()))?;
        match result {
            (false, _, _) => issues.push(issue(
                "root_folder",
                Severity::Error,
                format!("Root folder {} is missing or not a folder", root.path),
            )),
            (true, free, same) => {
                if let Some(free) = free.filter(|f| *f < LOW_SPACE_BYTES) {
                    #[allow(clippy::cast_precision_loss)]
                    let gib = free as f64 / 1_073_741_824.0;
                    issues.push(issue(
                        "disk_space",
                        Severity::Warning,
                        format!("Only {gib:.1} GiB free in {}", root.path),
                    ));
                }
                if !same && !retag {
                    issues.push(issue(
                        "hardlinks",
                        Severity::Warning,
                        format!("{} is on another filesystem than the download folder: files are copied, not hardlinked", root.path),
                    ));
                }
            }
        }
    }
    Ok(())
}

async fn check_providers(ctx: &Context, issues: &mut Vec<HealthIssue>) -> Result<(), JobError> {
    let acq = &ctx.acquisition;
    for row in repo_acquisition::providers(&ctx.db, None, true).await? {
        let result = match (row.kind.as_str(), row.implementation.as_str()) {
            ("indexer", "torznab") => match clients::indexer(acq, &row) {
                Ok(clients::Indexer::Torznab(t)) => t.test().await,
                Ok(_) => Ok(()),
                Err(e) => Err(e),
            },
            ("download_client", _) => match clients::qbittorrent(acq, &row) {
                Ok(q) => q.version().await.map(|_| ()),
                Err(e) => Err(e),
            },
            _ => Ok(()),
        };
        if let Err(e) = result {
            let source = if row.kind == "indexer" {
                "indexer"
            } else {
                "download_client"
            };
            issues.push(issue(source, Severity::Error, format!("{}: {e}", row.name)));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ housekeeping

pub(crate) async fn housekeeping(ctx: &Context, _: Periodic) -> Result<(), JobError> {
    // Retry requests whose tracks are still wanted (new uploads appear on indexers over time).
    for status in ["wanted", "partial"] {
        for r in repo_requests::list(&ctx.db, Some(status), 500, 0).await? {
            ctx.queue
                .schedule(kinds::SEARCH, &Search { request_id: r.id }, now_ms())
                .await?;
        }
    }
    let jobs = repo_jobs::prune(&ctx.db, 7 * 24 * HOUR_MS).await?;
    let sessions = repo_auth::prune_sessions(&ctx.db).await?;
    tracing::info!(jobs, sessions, "housekeeping done");
    Ok(())
}

// ------------------------------------------------------------------ backup

/// Backups go to `<config>/backups/fanfarr-<unix ms>.db`; the newest seven are kept.
pub(crate) async fn backup(ctx: &Context, _: Periodic) -> Result<(), JobError> {
    if ctx.db.backend() == fanfarr_db::Backend::Postgres {
        return Ok(());
    }
    let dir = ctx.acquisition.config_dir.join("backups");
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| JobError::Retry(e.to_string()))?;
    let path = dir.join(format!("fanfarr-{}.db", now_ms()));
    ctx.db.backup_to(&path).await?;
    let mut existing: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|e| JobError::Retry(e.to_string()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("fanfarr-"))
        })
        .collect();
    existing.sort();
    let excess = existing.len().saturating_sub(BACKUPS_KEPT);
    for old in existing.into_iter().take(excess) {
        tokio::fs::remove_file(old).await.ok();
    }
    tracing::info!(path = %path.display(), "database backup written");
    Ok(())
}

/// Existing backups, newest first: (file name, size in bytes).
pub fn backups(ctx: &Context) -> Vec<(String, u64)> {
    let dir = ctx.acquisition.config_dir.join("backups");
    let mut out: Vec<(String, u64)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|e| {
            Some((
                e.file_name().to_string_lossy().into_owned(),
                e.metadata().ok()?.len(),
            ))
        })
        .collect();
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out
}

// ------------------------------------------------------------------ yt-dlp update

/// Download the latest yt-dlp release to `<config>/bin/yt-dlp`, check it runs, then switch.
pub(crate) async fn ytdlp_update(ctx: &Context, _: Periodic) -> Result<(), JobError> {
    let acq = &ctx.acquisition;
    let Some(url) = &acq.ytdlp_update_url else {
        return Ok(());
    };
    let current = acq.ytdlp.version().await.ok();
    let bytes = acq
        .http
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| JobError::Retry(format!("yt-dlp download: {e}")))?
        .bytes()
        .await
        .map_err(|e| JobError::Retry(format!("yt-dlp download: {e}")))?;
    let bin = acq.config_dir.join("bin");
    let staged = bin.join("yt-dlp.new");
    let target = bin.join("yt-dlp");
    let io = |e: std::io::Error| JobError::Retry(format!("yt-dlp install: {e}"));
    tokio::fs::create_dir_all(&bin).await.map_err(io)?;
    tokio::fs::write(&staged, &bytes).await.map_err(io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
            .await
            .map_err(io)?;
    }
    let candidate = fanfarr_providers::ytdlp::YtDlp::new(staged.clone());
    let new_version = match candidate.version().await {
        Ok(v) => v,
        Err(e) => {
            tokio::fs::remove_file(&staged).await.ok();
            return Err(JobError::Fatal(format!(
                "downloaded yt-dlp does not run: {e}"
            )));
        }
    };
    if current.as_deref() == Some(new_version.as_str()) {
        tokio::fs::remove_file(&staged).await.ok();
        return Ok(());
    }
    tokio::fs::rename(&staged, &target).await.map_err(io)?;
    acq.ytdlp.set_binary(target);
    tracing::info!(from = current.as_deref().unwrap_or("?"), to = %new_version, "yt-dlp updated");
    fanfarr_db::repo_history::record(
        &ctx.db,
        None,
        "ytdlp_updated",
        &format!("yt-dlp updated to {new_version}"),
        &serde_json::json!({}),
    )
    .await?;
    Ok(())
}

// ------------------------------------------------------------------ notifications

/// Send to every enabled notifier. Failures are logged and surfaced as health issues; they never
/// fail the job, so one broken media server does not cause retries for the others.
pub(crate) async fn notify(ctx: &Context, n: Notification) -> Result<(), JobError> {
    let mut failures = Vec::new();
    for row in repo_acquisition::providers(&ctx.db, Some("notifier"), true).await? {
        let Ok(settings) = serde_json::from_str::<NotifierSettings>(&row.settings) else {
            continue;
        };
        if let Err(e) = settings.send(&ctx.acquisition.http, &n).await {
            tracing::warn!(notifier = %row.name, error = %e, "notification failed");
            failures.push(issue(
                "notifier",
                Severity::Warning,
                format!("{}: {e}", row.name),
            ));
        }
    }
    let mut health = ctx
        .acquisition
        .health
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    health.retain(|i| i.source != "notifier");
    health.extend(failures);
    Ok(())
}

/// Queue a notification (no-op when no notifier is configured).
pub(crate) async fn push_notification(
    ctx: &Context,
    event: &str,
    message: String,
    request_id: Option<i64>,
) -> Result<(), JobError> {
    if repo_acquisition::providers(&ctx.db, Some("notifier"), true)
        .await?
        .is_empty()
    {
        return Ok(());
    }
    ctx.queue
        .push(
            kinds::NOTIFY,
            &Notification {
                event: event.into(),
                message,
                request_id,
            },
        )
        .await?;
    Ok(())
}
