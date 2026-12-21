#![allow(clippy::unwrap_used)]

mod common;

use common::{Harness, eventually, harness};
use fake_providers::ids;
use fanfarr_db::repo_acquisition::{self, DownloadRow};
use fanfarr_db::{repo_jobs, repo_requests};
use fanfarr_jobs::requests::{self, RequestTarget};
use fanfarr_jobs::{downloads, kinds, runner};

/// Every lane except the library one, so completed downloads wait for an importer.
fn lanes() -> &'static [runner::Lane] {
    &runner::LANES[..4]
}

async fn request_album(h: &Harness) -> i64 {
    requests::create(
        &h.ctx,
        &RequestTarget::Album {
            release_group_mbid: ids::RELEASE_GROUP.into(),
        },
        "Test Pressing",
        "The Fixtures",
    )
    .await
    .unwrap()
}

async fn downloads_of(h: &Harness, request_id: i64) -> Vec<DownloadRow> {
    repo_acquisition::downloads(&h.ctx.db, &[], Some(request_id), 50)
        .await
        .unwrap()
}

async fn import_queued(h: &Harness) -> bool {
    repo_jobs::list_recent(&h.ctx.db, 100)
        .await
        .unwrap()
        .iter()
        .any(|j| j.kind == kinds::IMPORT)
}

#[tokio::test]
async fn album_is_grabbed_from_torrents_and_completes() {
    let h = harness(lanes()).await;
    h.add_torznab().await;
    h.add_qbittorrent().await;
    let id = request_album(&h).await;

    let download = eventually("torrent download to complete", || async {
        downloads_of(&h, id)
            .await
            .into_iter()
            .find(|d| d.status == "completed")
    })
    .await;
    assert_eq!(download.client, "qbittorrent");
    assert_eq!(
        download.title, "The Fixtures - Test Pressing (2020) [FLAC]",
        "FLAC beats MP3; fake and live are rejected"
    );
    assert!(
        std::path::Path::new(download.output_path.as_deref().unwrap())
            .join("01 - Opening Groove.flac")
            .exists()
    );

    let tracks = repo_requests::tracks(&h.ctx.db, id).await.unwrap();
    assert!(
        tracks
            .iter()
            .all(|t| t.status == "importing" && t.download_id == Some(download.id)),
        "{tracks:?}"
    );
    assert!(import_queued(&h).await);

    let candidates = repo_acquisition::candidates(&h.ctx.db, id).await.unwrap();
    assert_eq!(candidates.len(), 4);
    let fake = candidates
        .iter()
        .find(|c| c.title == "The Fixtures - Test Pressing [FLAC]")
        .unwrap();
    assert!(
        fake.rejections.contains("size_implausible"),
        "{}",
        fake.rejections
    );
}

#[tokio::test]
async fn youtube_fills_tracks_when_no_torrent_indexer() {
    let h = harness(lanes()).await;
    h.add_youtube().await;
    let id = request_album(&h).await;

    let done = eventually("three youtube downloads", || async {
        let all = downloads_of(&h, id).await;
        (all.iter().filter(|d| d.status == "completed").count() == 3).then_some(all)
    })
    .await;
    assert!(
        done.iter()
            .all(|d| d.client == "ytdlp" && d.track_mbid.is_some())
    );
    assert!(done.iter().all(|d| {
        d.output_path.as_deref().is_some_and(|p| {
            std::path::Path::new(p)
                .extension()
                .is_some_and(|e| e == "flac")
        })
    }));
}

#[tokio::test]
async fn without_indexers_tracks_stay_wanted_with_a_reason() {
    let h = harness(lanes()).await;
    let id = request_album(&h).await;
    let tracks = eventually("search to finish", || async {
        let tracks = repo_requests::tracks(&h.ctx.db, id).await.unwrap();
        (!tracks.is_empty() && tracks.iter().all(|t| t.last_error.is_some())).then_some(tracks)
    })
    .await;
    assert!(tracks.iter().all(|t| t.status == "wanted"));
    assert!(
        tracks[0]
            .last_error
            .as_deref()
            .unwrap()
            .contains("no indexer")
    );
}

#[tokio::test]
async fn torrent_can_be_paused_resumed_and_removed() {
    // Only metadata + search: grabbing happens, polling does not, so the torrent stays active.
    let h = harness(&runner::LANES[..2]).await;
    h.add_torznab().await;
    h.add_qbittorrent().await;
    let id = request_album(&h).await;
    let download = eventually("grab", || async {
        downloads_of(&h, id).await.into_iter().next()
    })
    .await;
    assert_eq!(download.status, "downloading");

    downloads::pause(&h.ctx, download.id).await.unwrap();
    assert_eq!(
        repo_acquisition::download(&h.ctx.db, download.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "paused"
    );
    assert!(
        repo_requests::tracks(&h.ctx.db, id)
            .await
            .unwrap()
            .iter()
            .all(|t| t.status == "paused")
    );
    assert!(matches!(
        downloads::pause(&h.ctx, download.id).await,
        Err(downloads::DownloadError::InvalidState { .. })
    ));

    downloads::resume(&h.ctx, download.id).await.unwrap();
    assert_eq!(
        repo_acquisition::download(&h.ctx.db, download.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "downloading"
    );

    downloads::remove(&h.ctx, download.id, true).await.unwrap();
    let removed = repo_acquisition::download(&h.ctx.db, download.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(removed.status, "failed");
    let blocked = repo_acquisition::blocked_keys(&h.ctx.db, "torrent")
        .await
        .unwrap();
    assert!(blocked.contains(fake_providers::TORZNAB_RELEASES[0].3));
}
