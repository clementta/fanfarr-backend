#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::TestApp;
use fake_providers::ids;
use serde_json::json;

#[tokio::test]
async fn providers_crud_masks_secrets_and_tests_connections() {
    let app = TestApp::new().await.signed_in().await;
    let url = format!("{}/qbittorrent", app.fakes);
    let body = json!({"kind": "download_client", "name": "qB", "settings": {"implementation": "qbittorrent", "url": url, "username": "admin", "password": "s3cret"}});
    let (status, created) = app
        .call("POST", "/api/v1/providers", Some(body.clone()))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["settings"]["password"], "••••••••");
    assert_eq!(created["settings"]["category"], "fanfarr");
    let id = created["id"].as_i64().unwrap();
    assert_eq!(
        app.call("POST", "/api/v1/providers", Some(body)).await.0,
        StatusCode::CONFLICT
    );

    // Saving the masked value keeps the stored password; the test endpoint uses it too.
    let mut settings = created["settings"].clone();
    settings["category"] = json!("music");
    let (status, updated) = app
        .call(
            "PUT",
            &format!("/api/v1/providers/{id}"),
            Some(json!({"kind": "download_client", "name": "qB", "settings": settings.clone()})),
        )
        .await;
    assert_eq!(
        (status, updated["settings"]["category"].clone()),
        (StatusCode::OK, json!("music"))
    );
    let (status, tested) = app
        .call(
            "POST",
            "/api/v1/providers/test",
            Some(json!({"id": id, "kind": "download_client", "settings": settings})),
        )
        .await;
    assert_eq!(
        (status, tested["message"].clone()),
        (StatusCode::OK, json!("qBittorrent v5.1.0"))
    );

    let wrong = json!({"kind": "download_client", "settings": {"implementation": "qbittorrent", "url": url, "username": "admin", "password": "wrong"}});
    assert_eq!(
        app.call("POST", "/api/v1/providers/test", Some(wrong))
            .await
            .0,
        StatusCode::BAD_GATEWAY
    );
    let invalid = json!({"kind": "indexer", "name": "x", "settings": {"implementation": "torznab", "url": "not-a-url"}});
    assert_eq!(
        app.call("POST", "/api/v1/providers", Some(invalid)).await.0,
        StatusCode::BAD_REQUEST
    );

    let yt = json!({"kind": "indexer", "settings": {"implementation": "youtube"}});
    let (_, tested) = app.call("POST", "/api/v1/providers/test", Some(yt)).await;
    assert_eq!(tested["message"], "yt-dlp 2026.12.01");

    let (_, list) = app.get("/api/v1/providers").await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(
        app.call("DELETE", &format!("/api/v1/providers/{id}"), None)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn quality_profile_round_trips() {
    let app = TestApp::new().await.signed_in().await;
    let (_, profile) = app.get("/api/v1/settings/quality").await;
    assert_eq!(profile["formats"][0], "flac_24");
    assert_eq!(profile["auto_grab_threshold"], 60);
    let body = json!({"formats": ["flac", "mp3_320"], "allow_youtube": false, "min_seeders": 3, "auto_grab_threshold": 70});
    let (status, saved) = app
        .call("PUT", "/api/v1/settings/quality", Some(body.clone()))
        .await;
    assert_eq!((status, saved), (StatusCode::OK, body));
    let bad =
        json!({"formats": [], "allow_youtube": false, "min_seeders": 3, "auto_grab_threshold": 70});
    assert_eq!(
        app.call("PUT", "/api/v1/settings/quality", Some(bad))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn request_flows_to_completed_download_with_candidates() {
    let app = TestApp::new().await.signed_in().await.with_workers().await;
    for body in [
        json!({"kind": "indexer", "name": "torznab", "settings": {"implementation": "torznab", "url": format!("{}/torznab", app.fakes)}}),
        json!({"kind": "download_client", "name": "qB", "settings": {"implementation": "qbittorrent", "url": format!("{}/qbittorrent", app.fakes), "save_path": app.dir().join("torrents")}}),
    ] {
        assert_eq!(
            app.call("POST", "/api/v1/providers", Some(body)).await.0,
            StatusCode::CREATED
        );
    }
    let (_, created) = app
        .call("POST", "/api/v1/requests", Some(json!({"kind": "album", "mbid": ids::RELEASE_GROUP, "title": "Test Pressing", "artist_credit": "The Fixtures"})))
        .await;
    let id = created["id"].as_i64().unwrap();

    let downloads = app
        .wait_for(&format!("/api/v1/downloads?request_id={id}"), |b| {
            b.as_array()
                .is_some_and(|a| a.first().is_some_and(|d| d["status"] == "completed"))
        })
        .await;
    assert_eq!(downloads[0]["request_title"], "Test Pressing");
    assert_eq!(downloads[0]["progress"], 100);

    let (_, candidates) = app.get(&format!("/api/v1/requests/{id}/candidates")).await;
    let candidates = candidates.as_array().unwrap();
    assert_eq!(candidates.len(), 4);
    assert_eq!(candidates[0]["accepted"], true);
    let rejected = candidates.iter().find(|c| c["accepted"] == false).unwrap();
    assert_ne!(rejected["rejections"], json!([]));

    let (_, active) = app.get("/api/v1/downloads?active=true").await;
    assert_eq!(
        active.as_array().unwrap().len(),
        1,
        "completed downloads wait for import"
    );
    let paused = app
        .call(
            "POST",
            &format!("/api/v1/downloads/{}/pause", downloads[0]["id"]),
            None,
        )
        .await;
    assert_eq!(paused.0, StatusCode::CONFLICT);
    assert_eq!(
        app.call("POST", "/api/v1/requests/999/search", None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn notifiers_are_listed_masked_and_testable() {
    let app = common::TestApp::new().await.signed_in().await;
    let base = app.fakes.clone();
    let body = serde_json::json!({"kind": "notifier", "name": "Navidrome",
        "settings": {"implementation": "navidrome", "url": format!("{base}/navidrome"), "username": "admin", "password": "pw"}});
    let (status, created) = app.call("POST", "/api/v1/providers", Some(body)).await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(created["settings"]["password"], "••••••••");
    let (_, list) = app.get("/api/v1/providers").await;
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .any(|p| p["kind"] == "notifier" && p["implementation"] == "navidrome")
    );

    let test = serde_json::json!({"id": created["id"], "kind": "notifier", "settings": created["settings"]});
    let (status, result) = app.call("POST", "/api/v1/providers/test", Some(test)).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{result}");
    assert_eq!(result["message"], "Notification delivered");
}
