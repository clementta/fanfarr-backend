#![allow(clippy::unwrap_used)]

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use common::TestApp;
use fake_providers::ids;
use serde_json::json;
use tower::ServiceExt;

#[tokio::test]
async fn setup_login_logout_and_api_key() {
    let app = TestApp::new().await;
    let (_, status) = app.get("/api/v1/auth/status").await;
    assert_eq!(status["setup_required"], true);

    let short = app
        .call(
            "POST",
            "/api/v1/auth/setup",
            Some(json!({"username": "a", "password": "short"})),
        )
        .await;
    assert_eq!(short.0, StatusCode::BAD_REQUEST);

    let app = app.signed_in().await;
    let (_, status) = app.get("/api/v1/auth/status").await;
    assert_eq!(
        (
            status["setup_required"].clone(),
            status["authenticated"].clone()
        ),
        (json!(false), json!(true))
    );
    assert_eq!(
        app.call(
            "POST",
            "/api/v1/auth/setup",
            Some(json!({"username": "x", "password": "hunter2hunter2"}))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );

    let (_, key) = app.get("/api/v1/auth/api-key").await;
    let key = key["api_key"].as_str().unwrap().to_owned();
    let with_key = Request::get("/api/v1/system/status")
        .header("x-api-key", &key)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.router.clone().oneshot(with_key).await.unwrap().status(),
        StatusCode::OK
    );
    let bad_key = Request::get("/api/v1/system/status")
        .header("x-api-key", "nope")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.router.clone().oneshot(bad_key).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );

    let wrong = app
        .call(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"username": "admin", "password": "wrong-password"})),
        )
        .await;
    assert_eq!(wrong.0, StatusCode::UNAUTHORIZED);
    let ok = app
        .send(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"username": "admin", "password": "hunter2hunter2"})),
        )
        .await;
    assert_eq!(ok.status(), StatusCode::NO_CONTENT);
    assert!(
        ok.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("HttpOnly")
    );

    assert_eq!(
        app.call("POST", "/api/v1/auth/logout", None).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.get("/api/v1/system/status").await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn cross_site_mutation_with_cookie_is_rejected() {
    let app = TestApp::new().await.signed_in().await;
    let request = Request::post("/api/v1/requests")
        .header(header::COOKIE, app.cookie.clone().unwrap())
        .header(header::HOST, "music.lan")
        .header(header::ORIGIN, "https://evil.example")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"kind": "album", "mbid": ids::RELEASE_GROUP, "title": "t", "artist_credit": "a"}).to_string()))
        .unwrap();
    assert_eq!(
        app.router.clone().oneshot(request).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn search_request_and_inspect() {
    let app = TestApp::new().await.signed_in().await;

    let (status, results) = app.get("/api/v1/search?q=fixtures").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(results["artists"][0]["name"], "The Fixtures");
    assert_eq!(results["albums"][0]["mbid"], ids::RELEASE_GROUP);
    assert_eq!(results["albums"][0]["request_id"], json!(null));
    assert_eq!(results["tracks"].as_array().unwrap().len(), 3);

    let (_, albums) = app
        .get(&format!("/api/v1/artists/{}/albums", ids::ARTIST))
        .await;
    assert_eq!(albums[0]["title"], "Test Pressing");
    let (_, editions) = app
        .get(&format!("/api/v1/albums/{}/editions", ids::RELEASE_GROUP))
        .await;
    assert_eq!(editions.as_array().unwrap().len(), 3);

    let body = json!({"kind": "album", "mbid": ids::RELEASE_GROUP, "title": "Test Pressing", "artist_credit": "The Fixtures"});
    let (status, created) = app
        .call("POST", "/api/v1/requests", Some(body.clone()))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_i64().unwrap();
    let (status, dup) = app.call("POST", "/api/v1/requests", Some(body)).await;
    assert_eq!(
        (status, dup["id"].as_i64()),
        (StatusCode::CONFLICT, Some(id))
    );

    let (_, results) = app.get("/api/v1/search?q=fixtures&type=album").await;
    assert_eq!(results["albums"][0]["request_id"], id);
    assert_eq!(results["artists"], json!([]));

    let (status, detail) = app.get(&format!("/api/v1/requests/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["status"], "resolving");
    assert_eq!(detail["history"][0]["event"], "requested");

    let (_, list) = app.get("/api/v1/requests").await;
    assert_eq!(list[0]["id"], id);

    let bad = app
        .call(
            "POST",
            "/api/v1/requests",
            Some(json!({"kind": "album", "mbid": "nope", "title": "", "artist_credit": ""})),
        )
        .await;
    assert_eq!(bad.0, StatusCode::BAD_REQUEST);

    assert_eq!(
        app.call(
            "PUT",
            &format!("/api/v1/requests/{id}/edition"),
            Some(json!({"release_mbid": ids::RELEASE_BONUS}))
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        app.call("DELETE", &format!("/api/v1/requests/{id}"), None)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.get(&format!("/api/v1/requests/{id}")).await.0,
        StatusCode::NOT_FOUND
    );
}
