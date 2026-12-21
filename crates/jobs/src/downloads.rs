//! Download lifecycle: qBittorrent polling, managed yt-dlp runs, pause / resume / remove.

use std::collections::HashMap;
use std::sync::Arc;

use fanfarr_db::repo_acquisition::{self, DownloadRow, DownloadUpdate};
use fanfarr_db::{now_ms, repo_history, repo_requests};
use fanfarr_providers::ProviderError;
use fanfarr_providers::qbittorrent::{TorrentInfo, TorrentState};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::acquisition::{Poll, Search, publish_download};
use crate::{Context, JobError, clients, kinds, requests};

const POLL_INTERVAL_MS: i64 = 5_000;

/// Payload of `ytdlp_download` and `import`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadJob {
    pub download_id: i64,
}

/// Why an action on a download was refused.
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("download not found")]
    NotFound,
    #[error("cannot {action} a download that is {status}")]
    InvalidState {
        action: &'static str,
        status: String,
    },
    #[error(transparent)]
    Job(#[from] JobError),
    #[error(transparent)]
    Db(#[from] fanfarr_db::DbError),
}

impl From<ProviderError> for DownloadError {
    fn from(error: ProviderError) -> Self {
        Self::Job(error.into())
    }
}

fn tracks_of(ctx_tracks: &[repo_requests::RequestTrackRow], download_id: i64) -> Vec<String> {
    ctx_tracks
        .iter()
        .filter(|t| t.download_id == Some(download_id))
        .map(|t| t.track_mbid.clone())
        .collect()
}

async fn set_tracks(
    ctx: &Context,
    download: &DownloadRow,
    status: &str,
    error: Option<&str>,
) -> Result<(), fanfarr_db::DbError> {
    let tracks = repo_requests::tracks(&ctx.db, download.request_id).await?;
    let mbids = tracks_of(&tracks, download.id);
    if !mbids.is_empty() {
        repo_requests::set_tracks_status(
            &ctx.db,
            download.request_id,
            Some(&mbids),
            status,
            None,
            error,
        )
        .await?;
    }
    requests::refresh_status(ctx, download.request_id).await?;
    Ok(())
}

async fn update(ctx: &Context, id: i64, u: &DownloadUpdate<'_>) -> Result<(), fanfarr_db::DbError> {
    repo_acquisition::update_download(&ctx.db, id, u).await?;
    publish_download(ctx, id).await
}

/// A download finished: hand it to the importer.
async fn completed(ctx: &Context, download: &DownloadRow, path: &str) -> Result<(), JobError> {
    update(
        ctx,
        download.id,
        &DownloadUpdate {
            status: Some("completed"),
            progress: Some(100),
            output_path: Some(path),
            error: Some(None),
            ..Default::default()
        },
    )
    .await?;
    set_tracks(ctx, download, "importing", None).await?;
    ctx.queue
        .push(
            kinds::IMPORT,
            &DownloadJob {
                download_id: download.id,
            },
        )
        .await?;
    Ok(())
}

/// A download failed for good: blocklist the release and search again.
async fn failed(
    ctx: &Context,
    download: &DownloadRow,
    block: Option<(&str, &str)>,
    reason: &str,
) -> Result<(), JobError> {
    update(
        ctx,
        download.id,
        &DownloadUpdate {
            status: Some("failed"),
            error: Some(Some(reason)),
            ..Default::default()
        },
    )
    .await?;
    if let Some((source, key)) = block {
        repo_acquisition::block(&ctx.db, source, key, &download.title, reason).await?;
    }
    set_tracks(ctx, download, "wanted", Some(reason)).await?;
    repo_history::record(
        &ctx.db,
        Some(download.request_id),
        "download_failed",
        &format!("\"{}\" failed: {reason}", download.title),
        &json!({ "download_id": download.id }),
    )
    .await?;
    ctx.queue
        .push(
            kinds::SEARCH,
            &Search {
                request_id: download.request_id,
            },
        )
        .await?;
    Ok(())
}

/// Poll qBittorrent for every active torrent download; reschedules itself while any remain.
pub(crate) async fn poll(ctx: &Context, _: Poll) -> Result<(), JobError> {
    let active: Vec<DownloadRow> =
        repo_acquisition::downloads(&ctx.db, &["queued", "downloading", "paused"], None, 500)
            .await?
            .into_iter()
            .filter(|d| d.client == "qbittorrent")
            .collect();
    if active.is_empty() {
        return Ok(());
    }
    let mut by_client: HashMap<Option<i64>, Vec<DownloadRow>> = HashMap::new();
    for d in active {
        by_client.entry(d.provider_id).or_default().push(d);
    }
    let mut transient = None;
    for (provider_id, downloads) in by_client {
        let row = match provider_id {
            Some(id) => repo_acquisition::provider(&ctx.db, id).await?,
            None => None,
        };
        let Some(row) = row else {
            for d in &downloads {
                failed(ctx, d, None, "download client was removed").await?;
            }
            continue;
        };
        let client = clients::qbittorrent(&ctx.acquisition, &row)?;
        let torrents = match client.torrents(None).await {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(client = row.name, error = %e, "qBittorrent poll failed");
                transient = Some(e.to_string());
                continue;
            }
        };
        for d in &downloads {
            let tag = d.external_id.as_deref().unwrap_or_default();
            let torrent = torrents
                .iter()
                .find(|t| t.tags.split(',').any(|x| x.trim() == tag));
            apply(ctx, d, torrent).await?;
        }
    }
    ctx.queue
        .schedule(
            kinds::POLL_DOWNLOADS,
            &Poll::default(),
            now_ms() + POLL_INTERVAL_MS,
        )
        .await?;
    if let Some(error) = transient {
        tracing::debug!(error, "will poll again");
    }
    Ok(())
}

async fn apply(
    ctx: &Context,
    d: &DownloadRow,
    torrent: Option<&TorrentInfo>,
) -> Result<(), JobError> {
    let Some(t) = torrent else {
        // Give qBittorrent a moment to register a just-added torrent.
        if now_ms() - d.created_at > 60_000 {
            failed(ctx, d, None, "torrent disappeared from qBittorrent").await?;
        }
        return Ok(());
    };
    let progress = i64::from(t.percent());
    match t.status() {
        TorrentState::Completed => completed(ctx, d, &t.content_path).await?,
        TorrentState::Failed => {
            failed(
                ctx,
                d,
                Some(("torrent", &t.hash)),
                &format!("qBittorrent reports {}", t.state),
            )
            .await?;
        }
        TorrentState::Paused if d.status != "paused" => {
            update(
                ctx,
                d.id,
                &DownloadUpdate {
                    status: Some("paused"),
                    progress: Some(progress),
                    ..Default::default()
                },
            )
            .await?;
            set_tracks(ctx, d, "paused", None).await?;
        }
        TorrentState::Downloading if d.status != "downloading" || d.progress != progress => {
            update(
                ctx,
                d.id,
                &DownloadUpdate {
                    status: Some("downloading"),
                    progress: Some(progress),
                    ..Default::default()
                },
            )
            .await?;
            if d.status != "downloading" {
                set_tracks(ctx, d, "downloading", None).await?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Run yt-dlp for one download. Cancellation (pause, removal) is not an error.
pub(crate) async fn ytdlp(
    ctx: Arc<Context>,
    DownloadJob { download_id }: DownloadJob,
) -> Result<(), JobError> {
    let Some(d) = repo_acquisition::download(&ctx.db, download_id).await? else {
        return Ok(());
    };
    if !matches!(d.status.as_str(), "queued" | "downloading") {
        return Ok(());
    }
    let url = d
        .external_id
        .clone()
        .ok_or_else(|| JobError::Fatal("download has no URL".into()))?;
    update(
        &ctx,
        d.id,
        &DownloadUpdate {
            status: Some("downloading"),
            error: Some(None),
            ..Default::default()
        },
    )
    .await?;
    set_tracks(&ctx, &d, "downloading", None).await?;

    let token = ctx.acquisition.start(d.id);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<u8>();
    let progress_ctx = Arc::clone(&ctx);
    let progress_task = tokio::spawn(async move {
        while let Some(percent) = rx.recv().await {
            let u = DownloadUpdate {
                progress: Some(i64::from(percent)),
                ..Default::default()
            };
            if update(&progress_ctx, download_id, &u).await.is_err() {
                break;
            }
        }
    });
    let dir = ctx.acquisition.youtube_dir(d.id);
    let result = ctx
        .acquisition
        .ytdlp
        .download(&url, &dir, &token, move |p| {
            tx.send(p).ok();
        })
        .await;
    ctx.acquisition.finish(d.id);
    progress_task.await.ok();

    match result {
        Ok(path) => completed(&ctx, &d, &path.to_string_lossy()).await,
        Err(ProviderError::Cancelled) => Ok(()),
        Err(ProviderError::YtDlp(message)) => {
            failed(&ctx, &d, Some(("youtube", &url)), &message).await
        }
        Err(e) => Err(e.into()),
    }
}

async fn torrent_hash(
    ctx: &Context,
    d: &DownloadRow,
) -> Result<(fanfarr_providers::qbittorrent::Qbittorrent, String), DownloadError> {
    let row = match d.provider_id {
        Some(id) => repo_acquisition::provider(&ctx.db, id).await?,
        None => None,
    }
    .ok_or_else(|| JobError::Fatal("download client was removed".into()))?;
    let client = clients::qbittorrent(&ctx.acquisition, &row)?;
    // Without its tag the torrent cannot be told apart from others (an empty tag matches all).
    let Some(tag) = d.external_id.clone().filter(|t| !t.is_empty()) else {
        return Err(DownloadError::InvalidState {
            action: "control",
            status: "still being sent to qBittorrent".into(),
        });
    };
    let hash = client
        .torrents(Some(&tag))
        .await?
        .into_iter()
        .next()
        .map(|t| t.hash)
        .ok_or_else(|| JobError::Fatal("torrent not found in qBittorrent".into()))?;
    Ok((client, hash))
}

async fn load(ctx: &Context, id: i64) -> Result<DownloadRow, DownloadError> {
    repo_acquisition::download(&ctx.db, id)
        .await?
        .ok_or(DownloadError::NotFound)
}

/// Pause a download (qBittorrent stop, or kill yt-dlp keeping the partial file).
///
/// # Errors
///
/// Unknown download, wrong state or client failure.
pub async fn pause(ctx: &Context, id: i64) -> Result<(), DownloadError> {
    let d = load(ctx, id).await?;
    if !matches!(d.status.as_str(), "queued" | "downloading") {
        return Err(DownloadError::InvalidState {
            action: "pause",
            status: d.status,
        });
    }
    if d.client == "qbittorrent" {
        let (client, hash) = torrent_hash(ctx, &d).await?;
        client.pause(&hash).await?;
    }
    update(
        ctx,
        id,
        &DownloadUpdate {
            status: Some("paused"),
            ..Default::default()
        },
    )
    .await?;
    ctx.acquisition.cancel(id);
    set_tracks(ctx, &d, "paused", None).await?;
    Ok(())
}

/// Resume a paused download.
///
/// # Errors
///
/// Unknown download, wrong state or client failure.
pub async fn resume(ctx: &Context, id: i64) -> Result<(), DownloadError> {
    let d = load(ctx, id).await?;
    if d.status != "paused" {
        return Err(DownloadError::InvalidState {
            action: "resume",
            status: d.status,
        });
    }
    if d.client == "qbittorrent" {
        let (client, hash) = torrent_hash(ctx, &d).await?;
        client.resume(&hash).await?;
        update(
            ctx,
            id,
            &DownloadUpdate {
                status: Some("downloading"),
                ..Default::default()
            },
        )
        .await?;
        ctx.queue
            .schedule(kinds::POLL_DOWNLOADS, &Poll::default(), now_ms())
            .await
            .map_err(JobError::from)?;
        set_tracks(ctx, &d, "downloading", None).await?;
    } else {
        update(
            ctx,
            id,
            &DownloadUpdate {
                status: Some("queued"),
                ..Default::default()
            },
        )
        .await?;
        ctx.queue
            .push(kinds::YTDLP_DOWNLOAD, &DownloadJob { download_id: id })
            .await
            .map_err(JobError::from)?;
        set_tracks(ctx, &d, "queued", None).await?;
    }
    Ok(())
}

/// Remove a download. Torrent data is never deleted by fanfarr; partial yt-dlp files are.
/// With `blocklist`, the release is never grabbed again and a new search starts.
///
/// # Errors
///
/// Unknown download or client failure.
pub async fn remove(ctx: &Context, id: i64, blocklist: bool) -> Result<(), DownloadError> {
    let d = load(ctx, id).await?;
    if matches!(d.status.as_str(), "importing" | "imported") {
        return Err(DownloadError::InvalidState {
            action: "remove",
            status: d.status,
        });
    }
    let mut key = d.external_id.clone().unwrap_or_default();
    if d.client == "qbittorrent" {
        if let Ok((client, hash)) = torrent_hash(ctx, &d).await {
            client.remove(&hash, false).await?;
            key = hash;
        }
    } else {
        ctx.acquisition.cancel(id);
        tokio::fs::remove_dir_all(ctx.acquisition.youtube_dir(id))
            .await
            .ok();
    }
    let source = if d.client == "qbittorrent" {
        "torrent"
    } else {
        "youtube"
    };
    if blocklist {
        failed(
            ctx,
            &d,
            Some((source, &key)),
            "removed and blocklisted by user",
        )
        .await?;
    } else {
        update(
            ctx,
            id,
            &DownloadUpdate {
                status: Some("failed"),
                error: Some(Some("removed by user")),
                ..Default::default()
            },
        )
        .await?;
        set_tracks(ctx, &d, "wanted", Some("download removed")).await?;
    }
    Ok(())
}
