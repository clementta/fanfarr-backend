//! Stateful fake qBittorrent. Active torrents progress over time (`FAKE_QBITTORRENT_SECONDS`
//! for a whole download, default 2) and stand still while paused, like the real client; on
//! completion the album's tracks are written as tiny FLAC files under the save path.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::extract::{Form, Query, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::audio::flac;
use crate::musicbrainz::ids;
use crate::torznab::RELEASES;

#[derive(Debug, Clone)]
struct Torrent {
    hash: String,
    name: String,
    tags: String,
    category: String,
    save_path: PathBuf,
    progress: f64,
    paused: bool,
    /// When `progress` was last brought up to date.
    updated: Instant,
}

impl Torrent {
    /// Advance progress by the time spent downloading since the last update.
    fn advance(&mut self) {
        let now = Instant::now();
        if !self.paused && self.progress < 1.0 {
            let step = now.duration_since(self.updated).as_secs_f64() / download_seconds();
            self.progress = (self.progress + step).min(1.0);
            if self.progress >= 1.0 {
                write_album(self);
            }
        }
        self.updated = now;
    }
}

fn download_seconds() -> f64 {
    std::env::var("FAKE_QBITTORRENT_SECONDS")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|s| *s > 0.0)
        .unwrap_or(2.0)
}

type Shared = Arc<Mutex<Vec<Torrent>>>;

pub(crate) fn router() -> Router {
    let state: Shared = Arc::default();
    Router::new()
        .route(
            "/qbittorrent/api/v2/app/webapiVersion",
            get(|| async { "2.11.4" }),
        )
        .route(
            "/qbittorrent/api/v2/app/version",
            get(|| async { "v5.1.0" }),
        )
        .route("/qbittorrent/api/v2/auth/login", post(login))
        .route("/qbittorrent/api/v2/torrents/add", post(add))
        .route("/qbittorrent/api/v2/torrents/info", get(info))
        .route(
            "/qbittorrent/api/v2/torrents/stop",
            post(|s, f| async move { set_paused(s, f, true) }),
        )
        .route(
            "/qbittorrent/api/v2/torrents/start",
            post(|s, f| async move { set_paused(s, f, false) }),
        )
        .route("/qbittorrent/api/v2/torrents/delete", post(delete))
        .route("/qbittorrent/api/v2/torrents/addTags", post(add_tags))
        .with_state(state)
}

fn lock(state: &Shared) -> std::sync::MutexGuard<'_, Vec<Torrent>> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn login(Form(form): Form<HashMap<String, String>>) -> impl IntoResponse {
    if form.get("password").is_some_and(|p| p == "wrong") {
        return ([(header::SET_COOKIE, "")], "Fails.").into_response();
    }
    ([(header::SET_COOKIE, "SID=fake; HttpOnly; path=/")], "Ok.").into_response()
}

async fn add(
    State(state): State<Shared>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    let url = form.get("urls").cloned().unwrap_or_default();
    let hash = url
        .split("btih:")
        .nth(1)
        .map(|rest| rest.split('&').next().unwrap_or(rest).to_ascii_lowercase())
        .or_else(|| {
            url.rsplit('/')
                .next()
                .map(|f| f.trim_end_matches(".torrent").to_owned())
        })
        .unwrap_or_default();
    let Some((name, ..)) = RELEASES.iter().find(|r| r.3 == hash) else {
        return (StatusCode::OK, "Fails.");
    };
    let save_path = form.get("savepath").filter(|p| !p.is_empty()).map_or_else(
        || std::env::temp_dir().join("fanfarr-fake-qbittorrent"),
        PathBuf::from,
    );
    let mut torrents = lock(&state);
    // Like qBittorrent: a torrent it already has is rejected and left untouched.
    if torrents.iter().any(|t| t.hash == hash) {
        return (StatusCode::OK, "Fails.");
    }
    torrents.push(Torrent {
        hash,
        name: (*name).to_owned(),
        tags: form.get("tags").cloned().unwrap_or_default(),
        category: form.get("category").cloned().unwrap_or_default(),
        save_path,
        progress: 0.0,
        paused: false,
        updated: Instant::now(),
    });
    (StatusCode::OK, "Ok.")
}

async fn info(
    State(state): State<Shared>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    let mut torrents = lock(&state);
    let mut out = Vec::new();
    for torrent in torrents.iter_mut() {
        if query
            .get("category")
            .is_some_and(|c| *c != torrent.category)
            || query
                .get("tag")
                .is_some_and(|tag| !torrent.tags.split(',').any(|t| t.trim() == tag))
        {
            continue;
        }
        torrent.advance();
        let state = match (torrent.paused, torrent.progress >= 1.0) {
            (_, true) => "stalledUP",
            (true, false) => "stoppedDL",
            (false, false) => "downloading",
        };
        out.push(json!({
            "hash": torrent.hash, "name": torrent.name, "progress": torrent.progress, "state": state,
            "content_path": torrent.save_path.join(&torrent.name), "save_path": torrent.save_path,
            "size": 61_000_000, "tags": torrent.tags, "category": torrent.category,
        }));
    }
    Json(Value::Array(out))
}

fn write_album(torrent: &Torrent) {
    let dir = torrent.save_path.join(&torrent.name);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    for i in 0..3 {
        let file = dir.join(format!("{:02} - {}.flac", i + 1, ids::TITLES[i]));
        std::fs::write(file, flac(ids::LENGTHS_MS[i])).ok();
    }
    std::fs::write(dir.join("folder.nfo"), b"fake").ok();
}

fn set_paused(
    State(state): State<Shared>,
    Form(form): Form<HashMap<String, String>>,
    paused: bool,
) -> StatusCode {
    let hashes = form.get("hashes").cloned().unwrap_or_default();
    for torrent in lock(&state)
        .iter_mut()
        .filter(|t| hashes.split('|').any(|h| h == t.hash))
    {
        torrent.advance();
        torrent.paused = paused;
    }
    StatusCode::OK
}

async fn delete(
    State(state): State<Shared>,
    Form(form): Form<HashMap<String, String>>,
) -> StatusCode {
    let hashes = form.get("hashes").cloned().unwrap_or_default();
    lock(&state).retain(|t| !hashes.split('|').any(|h| h == t.hash));
    StatusCode::OK
}

async fn add_tags(
    State(state): State<Shared>,
    Form(form): Form<HashMap<String, String>>,
) -> StatusCode {
    let hashes = form.get("hashes").cloned().unwrap_or_default();
    let tag = form.get("tags").cloned().unwrap_or_default();
    for torrent in lock(&state)
        .iter_mut()
        .filter(|t| hashes.split('|').any(|h| h == t.hash))
    {
        let mut tags: Vec<String> = torrent
            .tags
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect();
        if !tags.contains(&tag) {
            tags.push(tag.clone());
        }
        torrent.tags = tags.join(",");
    }
    StatusCode::OK
}
