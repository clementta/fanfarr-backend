#![allow(dead_code, clippy::unwrap_used)]

use fanfarr_db::Database;

pub(crate) struct TestDb {
    pub(crate) db: Database,
    _dir: Option<tempfile::TempDir>,
}

pub(crate) async fn test_db() -> TestDb {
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

pub(crate) fn unique(name: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{name}-{nanos}")
}
