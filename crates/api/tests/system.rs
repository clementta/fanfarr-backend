#![allow(clippy::unwrap_used)] // panicking is the failure mode of a test helper

use axum::body::Body;
use axum::http::{Request, StatusCode};
use fanfarr_api::{AppState, router};
use fanfarr_db::Database;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn app() -> axum::Router {
    let db = Database::connect("sqlite::memory:").await.unwrap();
    db.migrate().await.unwrap();
    router(AppState::new(db, "0.0.0-test"))
}

async fn get(path: &str) -> (StatusCode, Value) {
    let response = app()
        .await
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn status_reports_versions_and_backend() {
    let (status, body) = get("/api/v1/system/status").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"version": "0.0.0-test", "api_version": "v1", "database": "sqlite"})
    );
}

#[tokio::test]
async fn health_is_ok_with_a_live_database() {
    let (status, body) = get("/api/v1/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"status": "ok"}));
}

#[tokio::test]
async fn serves_openapi_document() {
    let (status, body) = get("/api/v1/openapi.json").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["paths"]["/api/v1/system/status"].is_object());
}
