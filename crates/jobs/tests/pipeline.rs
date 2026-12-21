#![allow(clippy::unwrap_used)]

mod common;

use std::time::Duration;

use fake_providers::ids;
use fanfarr_db::repo_requests;
use fanfarr_jobs::requests::{self, RequestTarget};
use fanfarr_jobs::{Context, runner};

async fn harness() -> common::Harness {
    common::harness(&runner::LANES[..1]).await
}

async fn wait_for_status(ctx: &Context, id: i64, wanted: &str) -> repo_requests::RequestRow {
    for _ in 0..100 {
        let row = repo_requests::get(&ctx.db, id).await.unwrap().unwrap();
        if row.status == wanted {
            return row;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("request {id} never reached {wanted}");
}

#[tokio::test]
async fn album_request_resolves_to_preferred_edition() {
    let h = harness().await;
    let mut events = h.ctx.events.subscribe();
    let target = RequestTarget::Album {
        release_group_mbid: ids::RELEASE_GROUP.into(),
    };
    let id = requests::create(&h.ctx, &target, "Test Pressing", "The Fixtures")
        .await
        .unwrap();

    let row = wait_for_status(&h.ctx, id, "wanted").await;
    assert_eq!(
        row.release_mbid.as_deref(),
        Some(ids::RELEASE_DIGITAL),
        "official digital 3-track edition"
    );
    let tracks = repo_requests::tracks(&h.ctx.db, id).await.unwrap();
    assert_eq!(
        tracks.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(),
        ids::TITLES[..3]
    );
    assert!(events.recv().await.is_ok());

    assert!(matches!(
        requests::create(&h.ctx, &target, "Test Pressing", "The Fixtures").await,
        Err(requests::RequestError::Duplicate(existing)) if existing == id
    ));
}

#[tokio::test]
async fn edition_override_and_track_request() {
    let h = harness().await;
    let album = RequestTarget::Album {
        release_group_mbid: ids::RELEASE_GROUP.into(),
    };
    let id = requests::create(&h.ctx, &album, "Test Pressing", "The Fixtures")
        .await
        .unwrap();
    wait_for_status(&h.ctx, id, "wanted").await;

    requests::choose_edition(&h.ctx, id, ids::RELEASE_BONUS)
        .await
        .unwrap();
    let row = wait_for_status(&h.ctx, id, "wanted").await;
    assert_eq!(
        (row.release_mbid.as_deref(), row.edition_locked),
        (Some(ids::RELEASE_BONUS), 1)
    );
    assert_eq!(repo_requests::tracks(&h.ctx.db, id).await.unwrap().len(), 4);

    let track = RequestTarget::Track {
        recording_mbid: ids::RECORDINGS[1].into(),
    };
    let tid = requests::create(&h.ctx, &track, "Middle Eight", "The Fixtures")
        .await
        .unwrap();
    wait_for_status(&h.ctx, tid, "wanted").await;
    let tracks = repo_requests::tracks(&h.ctx.db, tid).await.unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].recording_mbid, ids::RECORDINGS[1]);
}

#[tokio::test]
async fn unknown_release_group_fails_without_retry() {
    let h = harness().await;
    let target = RequestTarget::Album {
        release_group_mbid: "99999999-9999-4999-8999-999999999999".into(),
    };
    let id = requests::create(&h.ctx, &target, "Nope", "Nobody")
        .await
        .unwrap();
    let row = wait_for_status(&h.ctx, id, "failed").await;
    assert!(row.last_error.unwrap().contains("no releases"));
}
