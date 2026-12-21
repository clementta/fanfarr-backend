#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use fake_providers::ids;
use fanfarr_db::Database;
use fanfarr_metadata::{MusicBrainz, MusicBrainzConfig, credit_name};

async fn client(min_interval: Duration) -> (MusicBrainz, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::connect(&format!("sqlite://{}", dir.path().join("t.db").display()))
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let mut config = MusicBrainzConfig::new(
        Some(&fake_providers::spawn().await),
        "test",
        "test@example.invalid",
    );
    config.min_interval = min_interval;
    (MusicBrainz::new(db, config).unwrap(), dir)
}

#[tokio::test]
async fn searches_and_looks_up() {
    let (mb, _dir) = client(Duration::ZERO).await;

    let artists = mb.search_artists("fixtures", 5).await.unwrap();
    assert_eq!(artists[0].id, ids::ARTIST);

    let groups = mb.search_release_groups("test pressing", 5).await.unwrap();
    assert_eq!(groups[0].id, ids::RELEASE_GROUP);
    assert_eq!(credit_name(&groups[0].artist_credit), "The Fixtures");

    let releases = mb.release_group_releases(ids::RELEASE_GROUP).await.unwrap();
    assert_eq!(releases.len(), 3);
    assert_eq!(releases[2].track_count(), 4);

    let release = mb.release(ids::RELEASE_DIGITAL).await.unwrap();
    assert_eq!(release.media[0].tracks.len(), 3);
    assert_eq!(release.media[0].tracks[1].recording.id, ids::RECORDINGS[1]);

    let recording = mb.recording(ids::RECORDINGS[0]).await.unwrap();
    assert_eq!(
        recording.releases[0].release_group.as_ref().unwrap().id,
        ids::RELEASE_GROUP
    );

    assert!(matches!(
        mb.release("00000000-0000-4000-8000-000000000000").await,
        Err(fanfarr_metadata::MetadataError::NotFound)
    ));
}

#[tokio::test]
async fn rate_limit_spaces_requests_and_cache_skips_it() {
    let (mb, _dir) = client(Duration::from_millis(300)).await;
    let start = Instant::now();
    mb.search_artists("a", 1).await.unwrap();
    mb.search_artists("b", 1).await.unwrap();
    mb.search_artists("c", 1).await.unwrap();
    assert!(
        start.elapsed() >= Duration::from_millis(600),
        "three calls need two gaps"
    );

    let cached = Instant::now();
    mb.search_artists("a", 1).await.unwrap();
    assert!(
        cached.elapsed() < Duration::from_millis(250),
        "cache hit must not wait"
    );
}
