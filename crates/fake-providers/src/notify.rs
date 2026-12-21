//! Fake notification targets. Every call is recorded; `GET /_calls` lists them.

use std::sync::{Arc, Mutex};

use axum::extract::{Query, Request, State};
use axum::http::StatusCode;
use axum::routing::{any, get};
use axum::{Json, Router};
use serde_json::{Value, json};

type Calls = Arc<Mutex<Vec<String>>>;

pub(crate) fn router() -> Router {
    let calls: Calls = Arc::default();
    Router::new()
        .route("/_calls", get(list))
        .route("/webhook", any(record))
        .route("/jellyfin/Library/Refresh", any(record))
        .route("/plex/library/sections/all/refresh", any(plex))
        .route("/navidrome/rest/startScan", get(navidrome))
        .route("/ytdlp/release", get(ytdlp_release))
        .with_state(calls)
}

fn push(calls: &Calls, entry: String) {
    calls
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(entry);
}

async fn list(State(calls): State<Calls>) -> Json<Vec<String>> {
    Json(
        calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
    )
}

async fn record(State(calls): State<Calls>, request: Request) -> StatusCode {
    let line = format!("{} {}", request.method(), request.uri().path());
    let body = axum::body::to_bytes(request.into_body(), 1 << 20)
        .await
        .unwrap_or_default();
    push(&calls, format!("{line} {}", String::from_utf8_lossy(&body)));
    StatusCode::NO_CONTENT
}

async fn plex(State(calls): State<Calls>, request: Request) -> StatusCode {
    if request
        .headers()
        .get("x-plex-token")
        .is_some_and(|t| t == "bad")
    {
        return StatusCode::UNAUTHORIZED;
    }
    push(
        &calls,
        format!("{} {}", request.method(), request.uri().path()),
    );
    StatusCode::OK
}

async fn navidrome(
    State(calls): State<Calls>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    use md5::{Digest, Md5};
    let salt = q.get("s").cloned().unwrap_or_default();
    let expected = hex::encode(Md5::digest(format!("pw{salt}").as_bytes()));
    if q.get("t") != Some(&expected) {
        return Json(
            json!({"subsonic-response": {"status": "failed", "error": {"code": 40, "message": "Wrong username or password"}}}),
        );
    }
    push(&calls, "GET /navidrome/rest/startScan".into());
    Json(json!({"subsonic-response": {"status": "ok", "scanStatus": {"scanning": true}}}))
}

/// A "new yt-dlp release": a script that reports a future version.
async fn ytdlp_release() -> &'static str {
    "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 2099.01.01; exit 0; fi\nexit 1\n"
}
