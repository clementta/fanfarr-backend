#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::TestApp;
use serde_json::json;

#[tokio::test]
async fn health_and_openapi_are_public() {
    let app = TestApp::new().await;
    let (status, body) = app.get("/api/v1/health").await;
    assert_eq!((status, body), (StatusCode::OK, json!({"status": "ok"})));
    let (status, body) = app.get("/api/v1/openapi.json").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["paths"]["/api/v1/system/status"].is_object());
}

#[tokio::test]
async fn status_requires_auth() {
    let app = TestApp::new().await;
    assert_eq!(
        app.get("/api/v1/system/status").await.0,
        StatusCode::UNAUTHORIZED
    );
    let app = app.signed_in().await;
    let (status, body) = app.get("/api/v1/system/status").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"version": "0.0.0-test", "api_version": "v1", "database": "sqlite"})
    );
}

#[tokio::test]
async fn maintenance_endpoints() {
    let app = common::TestApp::new()
        .await
        .signed_in()
        .await
        .with_workers()
        .await;
    let (_, tasks) = app.get("/api/v1/system/tasks").await;
    let names: Vec<&str> = tasks
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"backup") && names.contains(&"health_check"));
    assert_eq!(
        app.call("POST", "/api/v1/system/tasks/nope", None).await.0,
        axum::http::StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.call("POST", "/api/v1/system/tasks/health_check", None)
            .await
            .0,
        axum::http::StatusCode::ACCEPTED
    );
    app.wait_for("/api/v1/system/health", |issues| {
        issues
            .as_array()
            .is_some_and(|a| a.iter().any(|i| i["source"] == "root_folder"))
    })
    .await;
    let (_, backups) = app.get("/api/v1/system/backups").await;
    assert!(backups.is_array());
}
