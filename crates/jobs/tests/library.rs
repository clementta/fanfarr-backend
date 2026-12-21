#![allow(clippy::unwrap_used)]

mod common;

use std::path::Path;

use common::{Harness, eventually, harness};
use fake_providers::ids;
use fanfarr_db::repo_library;
use fanfarr_db::repo_requests;
use fanfarr_jobs::library;
use fanfarr_jobs::requests::{self, RequestTarget};
use fanfarr_jobs::{kinds, runner};
use fanfarr_library::tags;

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

async fn wait_imported(h: &Harness, id: i64) -> repo_requests::RequestRow {
    eventually("request to be imported", || async {
        let r = repo_requests::get(&h.ctx.db, id).await.unwrap().unwrap();
        (r.status == "imported").then_some(r)
    })
    .await
}

#[tokio::test]
async fn torrent_album_lands_tagged_and_named_in_the_library() {
    let h = harness(&runner::LANES).await;
    let root = h.add_root().await;
    h.add_torznab().await;
    h.add_qbittorrent().await;
    let id = request_album(&h).await;
    wait_imported(&h, id).await;

    let album = root.join("The Fixtures/Test Pressing (2020)");
    for (i, title) in ids::TITLES[..3].iter().enumerate() {
        let path = album.join(format!("{:02} - {title}.flac", i + 1));
        let info = tags::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(info.facts.title.as_deref(), Some(*title));
        assert_eq!(
            info.facts.recording_mbid.as_deref(),
            Some(ids::RECORDINGS[i])
        );
        assert_eq!(info.release_mbid.as_deref(), Some(ids::RELEASE_DIGITAL));
    }
    assert!(album.join("cover.jpg").exists());

    // Retagging copies: the seeding file keeps its original (untagged) bytes.
    let seeding = h
        .dir
        .path()
        .join("torrents/The Fixtures - Test Pressing (2020) [FLAC]/01 - Opening Groove.flac");
    assert_eq!(tags::read(&seeding).unwrap().facts.title, None);

    let albums = repo_library::library_albums(&h.ctx.db).await.unwrap();
    assert_eq!((albums.len(), albums[0].file_count), (1, 3));
    let tracks = repo_requests::tracks(&h.ctx.db, id).await.unwrap();
    assert!(
        tracks
            .iter()
            .all(|t| t.status == "imported" && t.file_id.is_some())
    );
}

#[tokio::test]
async fn youtube_tracks_are_moved_and_rename_follows_the_template() {
    let h = harness(&runner::LANES).await;
    let root = h.add_root().await;
    h.add_youtube().await;
    let id = request_album(&h).await;
    wait_imported(&h, id).await;
    let first = root.join("The Fixtures/Test Pressing (2020)/01 - Opening Groove.flac");
    assert!(first.exists());
    assert!(
        !h.dir
            .path()
            .join("downloads/youtube")
            .read_dir()
            .unwrap()
            .any(|e| e.unwrap().path().join("fx1.flac").exists())
    );

    let mut settings = library::settings(&h.ctx).await.unwrap();
    settings.template = "{album_artist}/{album}/{track} {title}".into();
    library::save_settings(&h.ctx, &settings).await.unwrap();
    let plan = library::rename_plan(&h.ctx).await.unwrap();
    assert_eq!(plan.len(), 3);
    h.ctx
        .queue
        .push(kinds::RENAME, &library::Rename {})
        .await
        .unwrap();
    let renamed = root.join("The Fixtures/Test Pressing/1 Opening Groove.flac");
    eventually("rename", || async { renamed.exists().then_some(()) }).await;
    assert!(
        !root.join("The Fixtures/Test Pressing (2020)").exists(),
        "old folder pruned"
    );
    assert!(root.join("The Fixtures/Test Pressing/cover.jpg").exists());
    let files = repo_library::all_files(&h.ctx.db).await.unwrap();
    assert!(files.iter().all(|f| Path::new(&f.path).exists()));
}

#[tokio::test]
async fn scan_indexes_tagged_files_and_flags_unknown_ones() {
    let h = harness(&runner::LANES).await;
    let root = h.add_root().await;
    // A file tagged by another tool (or a previous install) for a release not yet in the catalog.
    let album = root.join("Someone/Somewhere");
    std::fs::create_dir_all(&album).unwrap();
    let tagged = album.join("02.flac");
    std::fs::write(&tagged, fake_providers::flac(180_000)).unwrap();
    let catalog_track = "44444444-4444-4444-8444-444444444442";
    tags::write(
        &tagged,
        &tags::TrackTags {
            title: "Middle Eight".into(),
            track_mbid: catalog_track.into(),
            release_mbid: ids::RELEASE_DIGITAL.into(),
            recording_mbid: ids::RECORDINGS[1].into(),
            track: 2,
            ..tags::TrackTags::default()
        },
        None,
    )
    .unwrap();
    std::fs::write(album.join("mystery.flac"), fake_providers::flac(90_000)).unwrap();

    h.ctx
        .queue
        .push(kinds::LIBRARY_SCAN, &library::Scan {})
        .await
        .unwrap();
    let files = eventually("scan", || async {
        let files = repo_library::all_files(&h.ctx.db).await.unwrap();
        (files.len() == 2).then_some(files)
    })
    .await;
    let unmatched = repo_library::unmatched_files(&h.ctx.db, 10).await.unwrap();
    assert_eq!(unmatched.len(), 1);
    assert!(unmatched[0].path.ends_with("mystery.flac"));
    let known = files.iter().find(|f| f.path.ends_with("02.flac")).unwrap();
    assert_eq!(known.track_mbid.as_deref(), Some(catalog_track));

    std::fs::remove_file(&tagged).unwrap();
    h.ctx
        .queue
        .push(kinds::LIBRARY_SCAN, &library::Scan {})
        .await
        .unwrap();
    eventually("removal", || async {
        (repo_library::all_files(&h.ctx.db).await.unwrap().len() == 1).then_some(())
    })
    .await;
}

#[tokio::test]
async fn without_a_root_folder_tracks_need_review() {
    let h = harness(&runner::LANES).await;
    h.add_youtube().await;
    let id = request_album(&h).await;
    let tracks = eventually("needs review", || async {
        let t = repo_requests::tracks(&h.ctx.db, id).await.unwrap();
        (t.len() == 3 && t.iter().all(|t| t.status == "needs_review")).then_some(t)
    })
    .await;
    assert!(
        tracks[0]
            .last_error
            .as_deref()
            .unwrap()
            .contains("root folder")
    );
}

#[tokio::test]
async fn re_request_adopts_torrent_still_in_qbittorrent() {
    let h = harness(&runner::LANES).await;
    h.add_root().await;
    h.add_torznab().await;
    h.add_qbittorrent().await;
    let first = request_album(&h).await;
    wait_imported(&h, first).await;

    // The torrent keeps seeding in qBittorrent; SQLite may hand the new rows the same ids.
    assert!(requests::delete(&h.ctx, first).await.unwrap());
    let second = request_album(&h).await;
    let r = wait_imported(&h, second).await;
    assert_eq!(r.status, "imported");
    let downloads = fanfarr_db::repo_acquisition::downloads(&h.ctx.db, &[], Some(second), 10)
        .await
        .unwrap();
    assert_eq!(downloads.len(), 1);
    assert!(
        downloads[0]
            .external_id
            .as_deref()
            .unwrap()
            .starts_with(&format!("fanfarr-{}-", downloads[0].id))
    );
}
