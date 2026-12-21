#![allow(dead_code, clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use fanfarr_api::{AppState, AuthConfig, router};
use fanfarr_db::Database;
use fanfarr_jobs::{Context, EventBus, Queue};
use fanfarr_metadata::{MusicBrainz, MusicBrainzConfig};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

pub(crate) struct TestApp {
    pub(crate) router: axum::Router,
    pub(crate) ctx: Arc<Context>,
    pub(crate) cookie: Option<String>,
    pub(crate) fakes: String,
    tmp: tempfile::TempDir,
}

impl TestApp {
    pub(crate) async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::connect(&format!("sqlite://{}", dir.path().join("t.db").display()))
            .await
            .unwrap();
        db.migrate().await.unwrap();
        fanfarr_api::ensure_api_key(&db).await.unwrap();
        let fakes = fake_providers::spawn().await;
        let mut config = MusicBrainzConfig::new(Some(&fakes), "test", "test");
        config.min_interval = Duration::ZERO;
        config.coverart_url = format!("{fakes}/coverart");
        let ytdlp = fake_providers::ytdlp::install(&dir.path().join("bin")).unwrap();
        let ctx = Arc::new(Context {
            acquisition: fanfarr_jobs::clients::Acquisition::new(
                "test",
                ytdlp,
                dir.path().join("downloads"),
            )
            .unwrap(),
            musicbrainz: MusicBrainz::new(db.clone(), config).unwrap(),
            queue: Queue::new(db.clone()),
            events: EventBus::default(),
            db,
        });
        let router = router(AppState::new(
            Arc::clone(&ctx),
            "0.0.0-test",
            AuthConfig::default(),
        ));
        Self {
            router,
            ctx,
            cookie: None,
            fakes,
            tmp: dir,
        }
    }

    pub(crate) fn dir(&self) -> &std::path::Path {
        self.tmp.path()
    }

    /// Start all job workers.
    pub(crate) async fn with_workers(self) -> Self {
        let (tx, rx) = tokio::sync::watch::channel(false);
        fanfarr_jobs::runner::spawn(Arc::clone(&self.ctx), &fanfarr_jobs::runner::LANES, rx)
            .await
            .detach_all();
        std::mem::forget(tx);
        self
    }

    /// Poll a GET until `check` accepts the body, or panic after ~10 s.
    pub(crate) async fn wait_for(&self, path: &str, check: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..200 {
            let (_, body) = self.get(path).await;
            if check(&body) {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting on {path}");
    }

    /// Run setup and keep the session cookie.
    pub(crate) async fn signed_in(mut self) -> Self {
        let response = self
            .send(
                "POST",
                "/api/v1/auth/setup",
                Some(serde_json::json!({"username": "admin", "password": "hunter2hunter2"})),
            )
            .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        self.cookie = Some(cookie.split(';').next().unwrap().to_owned());
        self
    }

    pub(crate) async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> axum::response::Response {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(cookie) = &self.cookie {
            request = request.header(header::COOKIE, cookie);
        }
        let body = match body {
            Some(json) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(json.to_string())
            }
            None => Body::empty(),
        };
        self.router
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap()
    }

    pub(crate) async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let response = self.send(method, path, body).await;
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, value)
    }

    pub(crate) async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.call("GET", path, None).await
    }
}
