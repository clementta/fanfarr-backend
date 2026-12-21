#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::TestApp;
use fake_providers::ids;
use serde_json::json;

#[tokio::test]
async fn root_folders_settings_and_imported_album() {
    let app = TestApp::new().await.signed_in().await.with_workers().await;
    let music = app.dir().join("music");
    std::fs::create_dir_all(&music).unwrap();

    let missing = app
        .call(
            "POST",
            "/api/v1/library/roots",
            Some(json!({"path": "/does/not/exist"})),
        )
        .await;
    assert_eq!(missing.0, StatusCode::BAD_REQUEST);
    let (status, root) = app
        .call(
            "POST",
            "/api/v1/library/roots",
            Some(json!({"path": music})),
        )
        .await;
    assert_eq!(
        (status, root["accessible"].clone()),
        (StatusCode::CREATED, json!(true))
    );
    assert_eq!(
        app.call(
            "POST",
            "/api/v1/library/roots",
            Some(json!({"path": music}))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );

    let (_, settings) = app.get("/api/v1/settings/library").await;
    assert_eq!(settings["retag"], true);
    assert_eq!(
        std::path::Path::new(settings["example"].as_str().unwrap())
            .extension()
            .unwrap(),
        "flac"
    );
    let bad = json!({"template": "{album}/{nope}", "retag": true, "acoustid_api_key": ""});
    let (status, problem) = app.call("PUT", "/api/v1/settings/library", Some(bad)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(problem["detail"].as_str().unwrap().contains("nope"));
    let good = json!({"template": "{album_artist}/{album} ({year})/{disc_prefix}{track:02} - {title}", "retag": true, "acoustid_api_key": "k3y"});
    let (_, saved) = app
        .call("PUT", "/api/v1/settings/library", Some(good))
        .await;
    assert_eq!(saved["acoustid_api_key"], "••••••••");

    app.call("POST", "/api/v1/providers", Some(json!({"kind": "indexer", "name": "YouTube", "settings": {"implementation": "youtube"}}))).await;
    let (_, created) = app
        .call("POST", "/api/v1/requests", Some(json!({"kind": "album", "mbid": ids::RELEASE_GROUP, "title": "Test Pressing", "artist_credit": "The Fixtures"})))
        .await;
    let id = created["id"].as_i64().unwrap();
    app.wait_for(&format!("/api/v1/requests/{id}"), |r| {
        r["status"] == "imported"
    })
    .await;

    let (_, albums) = app.get("/api/v1/library/albums").await;
    assert_eq!(albums[0]["file_count"], 3);
    let (_, album) = app
        .get(&format!(
            "/api/v1/library/albums/{}",
            albums[0]["release_mbid"].as_str().unwrap()
        ))
        .await;
    assert!(
        album["tracks"][0]["file"]["path"]
            .as_str()
            .unwrap()
            .ends_with("01 - Opening Groove.flac")
    );

    let (_, preview) = app.get("/api/v1/library/rename").await;
    assert_eq!(preview, json!([]), "files already follow the template");
    let (_, history) = app.get("/api/v1/history").await;
    assert!(
        history
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["event"] == "imported")
    );
    let (_, unmatched) = app.get("/api/v1/library/unmatched").await;
    assert_eq!(unmatched, json!([]));
    assert_eq!(
        app.call("POST", "/api/v1/library/scan", None).await.0,
        StatusCode::ACCEPTED
    );
}
