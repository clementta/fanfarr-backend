#![allow(clippy::unwrap_used)]

mod common;

use common::{test_db, unique};
use fanfarr_db::repo_catalog::{ReleaseRow, TrackRow};
use fanfarr_db::{now_ms, repo_auth, repo_catalog, repo_history, repo_jobs, repo_requests};
use serde_json::json;

fn release(mbid: &str, group: &str) -> ReleaseRow {
    ReleaseRow {
        mbid: mbid.into(),
        release_group_mbid: group.into(),
        title: "Test Pressing".into(),
        artist_credit: "The Fixtures".into(),
        album_artist_mbid: None,
        status: Some("Official".into()),
        country: Some("XW".into()),
        date: Some("2020-01-01".into()),
        formats: "Digital Media".into(),
        track_count: 2,
        disc_count: 1,
        primary_type: Some("Album".into()),
    }
}

fn track(mbid: &str, release: &str, position: i64) -> TrackRow {
    TrackRow {
        mbid: mbid.into(),
        release_mbid: release.into(),
        recording_mbid: format!("rec-{mbid}"),
        disc: 1,
        position,
        title: format!("Song {position}"),
        artist_credit: "The Fixtures".into(),
        length_ms: Some(180_000),
    }
}

#[tokio::test]
async fn edition_and_tracks_round_trip() {
    let t = test_db().await;
    let (rel, group) = (unique("rel"), unique("rg"));
    let tracks = [track(&unique("t1"), &rel, 1), track(&unique("t2"), &rel, 2)];

    let mut tx = t.db.begin().await.unwrap();
    repo_catalog::upsert_release(&mut tx.conn(), &release(&rel, &group), &tracks)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let id = repo_requests::insert(
        &t.db,
        &repo_requests::NewRequest {
            kind: "album",
            release_group_mbid: Some(&group),
            recording_mbid: None,
            title: "Test Pressing",
            artist_credit: "The Fixtures",
        },
    )
    .await
    .unwrap();
    assert_eq!(
        repo_requests::get(&t.db, id).await.unwrap().unwrap().status,
        "resolving"
    );

    let mbids: Vec<String> = tracks.iter().map(|t| t.mbid.clone()).collect();
    let mut tx = t.db.begin().await.unwrap();
    repo_requests::set_edition(&mut tx.conn(), id, &group, &rel, false, &mbids)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let rows = repo_requests::tracks(&t.db, id).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].position, 1);
    assert!(rows.iter().all(|r| r.status == "wanted"));

    repo_requests::set_tracks_status(&t.db, id, Some(&mbids[..1]), "queued", Some(7), None)
        .await
        .unwrap();
    let rows = repo_requests::tracks(&t.db, id).await.unwrap();
    assert_eq!(
        (rows[0].status.as_str(), rows[0].download_id),
        ("queued", Some(7))
    );
    assert_eq!(rows[1].status, "wanted");

    assert_eq!(
        repo_requests::find_active_duplicate(&t.db, Some(&group), None)
            .await
            .unwrap(),
        Some(id)
    );
    repo_history::record(&t.db, Some(id), "test", "hello", &json!({"a": 1}))
        .await
        .unwrap();
    assert_eq!(
        repo_history::list(&t.db, Some(id), 10).await.unwrap().len(),
        1
    );
    assert!(repo_requests::delete(&t.db, id).await.unwrap());
}

#[tokio::test]
async fn jobs_are_claimed_once_and_retried() {
    let t = test_db().await;
    let kind = unique("kind");
    let id = repo_jobs::enqueue(&t.db, &kind, &json!({"x": 1}), now_ms() - 1)
        .await
        .unwrap();
    assert!(
        repo_jobs::exists_active(&t.db, &kind, &json!({"x": 1}))
            .await
            .unwrap()
    );

    let job = repo_jobs::claim(&t.db, &[&kind], 60_000)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (job.id, job.status.as_str(), job.attempts),
        (id, "running", 1)
    );
    assert!(
        repo_jobs::claim(&t.db, &[&kind], 60_000)
            .await
            .unwrap()
            .is_none()
    );

    repo_jobs::fail(&t.db, id, "boom", Some(now_ms() - 1))
        .await
        .unwrap();
    let again = repo_jobs::claim(&t.db, &[&kind], 60_000)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (again.attempts, again.last_error.as_deref()),
        (2, Some("boom"))
    );
    repo_jobs::complete(&t.db, id).await.unwrap();
    assert!(
        !repo_jobs::exists_active(&t.db, &kind, &json!({"x": 1}))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn future_jobs_wait() {
    let t = test_db().await;
    let kind = unique("later");
    repo_jobs::enqueue(&t.db, &kind, &json!({}), now_ms() + 60_000)
        .await
        .unwrap();
    assert!(
        repo_jobs::claim(&t.db, &[&kind], 1_000)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn sessions_resolve_to_users_until_deleted() {
    let t = test_db().await;
    let name = unique("admin");
    let user_id = repo_auth::create_user(&t.db, &name, "hash", "admin")
        .await
        .unwrap();
    assert!(repo_auth::user_count(&t.db).await.unwrap() >= 1);
    let token = unique("token");
    repo_auth::create_session(&t.db, user_id, &token, now_ms() + 60_000)
        .await
        .unwrap();
    assert_eq!(
        repo_auth::session_user(&t.db, &token)
            .await
            .unwrap()
            .unwrap()
            .username,
        name
    );
    repo_auth::delete_session(&t.db, &token).await.unwrap();
    assert!(
        repo_auth::session_user(&t.db, &token)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn mb_cache_honours_max_age() {
    let t = test_db().await;
    let key = unique("key");
    repo_catalog::cache_put(&t.db, &key, "{}").await.unwrap();
    assert_eq!(
        repo_catalog::cache_get(&t.db, &key, 60_000)
            .await
            .unwrap()
            .as_deref(),
        Some("{}")
    );
    assert!(
        repo_catalog::cache_get(&t.db, &key, -1)
            .await
            .unwrap()
            .is_none()
    );
}
