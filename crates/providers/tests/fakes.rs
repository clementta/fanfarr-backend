#![allow(clippy::unwrap_used)]

use std::time::Duration;

use fanfarr_providers::qbittorrent::{Qbittorrent, TorrentState};
use fanfarr_providers::torznab::Torznab;
use fanfarr_providers::ytdlp::YtDlp;
use fanfarr_providers::{ProviderError, SearchQuery, SourceKind, http_client};
use tokio_util::sync::CancellationToken;

fn album() -> SearchQuery {
    SearchQuery {
        artist: "The Fixtures".into(),
        title: "Test Pressing".into(),
        year: Some("2020".into()),
    }
}

#[tokio::test]
async fn torznab_search_and_errors() {
    let base = fake_providers::spawn().await;
    let http = http_client("fanfarr-test").unwrap();
    let indexer = Torznab::new(http.clone(), &format!("{base}/torznab"), "key", &[3000]);
    indexer.test().await.unwrap();
    let results = indexer.search(&album()).await.unwrap();
    assert_eq!(results.len(), 4);
    assert!(
        results
            .iter()
            .all(|r| r.source == SourceKind::Torrent && r.url.starts_with("magnet:"))
    );
    let none = indexer
        .search(&SearchQuery {
            artist: "Nobody".into(),
            title: "Nothing".into(),
            year: None,
        })
        .await
        .unwrap();
    assert_eq!(none, vec![]);

    let bad = Torznab::new(http, &format!("{base}/torznab"), "bad", &[3000]);
    assert!(matches!(
        bad.test().await,
        Err(ProviderError::Invalid { .. })
    ));
}

#[tokio::test]
async fn qbittorrent_lifecycle_writes_files() {
    let base = fake_providers::spawn().await;
    let save = tempfile::tempdir().unwrap();
    let qb = Qbittorrent::new(
        "t",
        &format!("{base}/qbittorrent"),
        "admin",
        "secret",
        "fanfarr",
        save.path().to_str().unwrap(),
    )
    .unwrap();
    assert_eq!(qb.version().await.unwrap(), "v5.1.0");

    let (title, _, _, hash) = fake_providers::TORZNAB_RELEASES[0];
    qb.add(&format!("magnet:?xt=urn:btih:{hash}&dn=x"), "fanfarr-1")
        .await
        .unwrap();
    let first = qb.torrents(Some("fanfarr-1")).await.unwrap();
    assert_eq!(
        (first.len(), first[0].status()),
        (1, TorrentState::Downloading)
    );
    assert!(first[0].percent() < 100);
    assert_eq!(first[0].name, title);
    // qBittorrent rejects a torrent it already has.
    assert!(
        qb.add(&format!("magnet:?xt=urn:btih:{hash}&dn=x"), "fanfarr-2")
            .await
            .is_err()
    );
    qb.add_tag(hash, "fanfarr-2").await.unwrap();
    assert_eq!(qb.torrents(Some("fanfarr-2")).await.unwrap().len(), 1);

    qb.pause(hash).await.unwrap();
    let paused = qb.torrents(Some("fanfarr-1")).await.unwrap()[0].clone();
    assert_eq!(paused.status(), TorrentState::Paused);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let still = qb.torrents(Some("fanfarr-1")).await.unwrap()[0].percent();
    assert_eq!(still, paused.percent(), "no progress while paused");

    qb.resume(hash).await.unwrap();
    let mut done = Vec::new();
    for _ in 0..50 {
        done = qb.torrents(Some("fanfarr-1")).await.unwrap();
        if done[0].status() == TorrentState::Completed {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(done[0].status(), TorrentState::Completed);
    let files = std::fs::read_dir(&done[0].content_path).unwrap().count();
    assert_eq!(files, 4, "3 tracks + an nfo");
    assert_eq!(qb.torrents(Some("other")).await.unwrap(), vec![]);

    qb.remove(hash, false).await.unwrap();
    assert_eq!(qb.torrents(None).await.unwrap(), vec![]);

    let wrong = Qbittorrent::new(
        "t",
        &format!("{base}/qbittorrent"),
        "admin",
        "wrong",
        "fanfarr",
        "",
    )
    .unwrap();
    assert!(matches!(
        wrong.version().await,
        Err(ProviderError::Unauthorized { .. })
    ));
}

#[tokio::test]
async fn ytdlp_search_download_and_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let ytdlp = YtDlp::new(fake_providers::ytdlp::install(dir.path()).unwrap());
    assert_eq!(ytdlp.version().await.unwrap(), "2026.12.01");

    let query = SearchQuery {
        artist: "The Fixtures".into(),
        title: "Opening Groove".into(),
        year: None,
    };
    let results = ytdlp.search(&query, 5).await.unwrap();
    assert_eq!(results.len(), 3);
    let topic = &results[1];
    assert_eq!(topic.channel.as_deref(), Some("The Fixtures - Topic"));
    assert_eq!(topic.duration_ms, Some(200_000));

    let out = dir.path().join("downloads");
    let mut seen = Vec::new();
    let path = ytdlp
        .download(&topic.url, &out, &CancellationToken::new(), |p| {
            seen.push(p);
        })
        .await
        .unwrap();
    assert!(path.ends_with("fx1.flac") && path.exists());
    assert_eq!(seen.last(), Some(&100));
    assert!(seen.contains(&50));

    let failed = ytdlp
        .download(
            "https://www.youtube.com/watch?v=gone",
            &out,
            &CancellationToken::new(),
            |_| {},
        )
        .await;
    assert!(matches!(failed, Err(ProviderError::YtDlp(m)) if m.contains("Video unavailable")));
}

#[tokio::test]
async fn ytdlp_download_can_be_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let script = fake_providers::ytdlp::install(dir.path()).unwrap();
    // A wrapper that slows the fake down so cancellation happens mid-download.
    let slow = dir.path().join("slow-yt-dlp");
    std::fs::write(
        &slow,
        format!(
            "#!/bin/sh\nFAKE_YTDLP_STEP_SECONDS=5 exec '{}' \"$@\"\n",
            script.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let ytdlp = YtDlp::new(slow);
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        trigger.cancel();
    });
    let started = std::time::Instant::now();
    let result = ytdlp
        .download(
            "https://www.youtube.com/watch?v=fx2",
            dir.path(),
            &cancel,
            |_| {},
        )
        .await;
    assert!(matches!(result, Err(ProviderError::Cancelled)));
    assert!(started.elapsed() < Duration::from_secs(3));
}
