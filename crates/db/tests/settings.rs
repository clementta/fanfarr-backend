//! Runs against SQLite by default; set `FANFARR_TEST_DATABASE_URL` to a Postgres URL to run the
//! same suite on Postgres (CI does both, ADR 0013). An empty value means SQLite.

#![allow(clippy::unwrap_used)] // panicking is the failure mode of a test helper

use fanfarr_db::Database;
use serde_json::json;

struct TestDb {
    db: Database,
    _dir: Option<tempfile::TempDir>,
}

async fn test_db() -> TestDb {
    let (url, dir) = if let Some(url) = std::env::var("FANFARR_TEST_DATABASE_URL")
        .ok()
        .filter(|url| !url.is_empty())
    {
        (url, None)
    } else {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("test.db").display());
        (url, Some(dir))
    };
    let db = Database::connect(&url).await.unwrap();
    db.migrate().await.unwrap();
    TestDb { db, _dir: dir }
}

fn unique_key(name: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("test.{name}.{nanos}")
}

#[tokio::test]
async fn missing_setting_is_none() {
    let t = test_db().await;
    assert_eq!(
        t.db.settings().get(&unique_key("missing")).await.unwrap(),
        None
    );
}

#[tokio::test]
async fn set_then_get_round_trips_and_upserts() {
    let t = test_db().await;
    let key = unique_key("round_trip");
    let repo = t.db.settings();

    repo.set(&key, &json!({"template": "{album_artist}/{album}"}))
        .await
        .unwrap();
    assert_eq!(
        repo.get(&key).await.unwrap(),
        Some(json!({"template": "{album_artist}/{album}"}))
    );

    repo.set(&key, &json!(42)).await.unwrap();
    assert_eq!(repo.get(&key).await.unwrap(), Some(json!(42)));
}

#[tokio::test]
async fn migrations_are_idempotent_and_ping_works() {
    let t = test_db().await;
    t.db.migrate().await.unwrap();
    t.db.ping().await.unwrap();
}

#[tokio::test]
async fn rejects_unknown_url_scheme() {
    assert!(Database::connect("mysql://localhost/x").await.is_err());
}
