use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use std::collections::HashMap;

/// Fixed identifiers of the fictional catalog.
pub mod ids {
    pub const ARTIST: &str = "11111111-1111-4111-8111-111111111111";
    pub const RELEASE_GROUP: &str = "22222222-2222-4222-8222-222222222222";
    pub const RELEASE_DIGITAL: &str = "33333333-3333-4333-8333-333333333331";
    pub const RELEASE_VINYL: &str = "33333333-3333-4333-8333-333333333332";
    pub const RELEASE_BONUS: &str = "33333333-3333-4333-8333-333333333333";
    pub const RECORDINGS: [&str; 4] = [
        "55555555-5555-4555-8555-555555555551",
        "55555555-5555-4555-8555-555555555552",
        "55555555-5555-4555-8555-555555555553",
        "55555555-5555-4555-8555-555555555554",
    ];
    pub const TITLES: [&str; 4] = ["Opening Groove", "Middle Eight", "Run-out", "Bonus Beat"];
    pub const LENGTHS_MS: [u64; 4] = [200_000, 180_000, 240_000, 150_000];
}

pub(crate) fn router() -> Router {
    Router::new()
        .route("/ws/2/artist", get(search_artists))
        .route("/ws/2/release-group", get(release_groups))
        .route("/ws/2/recording", get(search_recordings))
        .route("/ws/2/recording/{id}", get(recording))
        .route("/ws/2/release", get(browse_releases))
        .route("/ws/2/release/{id}", get(release))
}

fn credit() -> Value {
    json!([{ "name": "The Fixtures", "joinphrase": "", "artist": { "id": ids::ARTIST, "name": "The Fixtures" } }])
}

fn release_group() -> Value {
    json!({
        "id": ids::RELEASE_GROUP, "title": "Test Pressing", "primary-type": "Album",
        "secondary-types": [], "first-release-date": "2020-01-01", "artist-credit": credit(), "score": 100
    })
}

/// (mbid, country, date, format, track count, track id prefix)
const RELEASES: [(&str, &str, &str, &str, usize, char); 3] = [
    (
        ids::RELEASE_DIGITAL,
        "XW",
        "2020-01-01",
        "Digital Media",
        3,
        '4',
    ),
    (ids::RELEASE_VINYL, "GB", "2020-02-01", "12\" Vinyl", 3, '6'),
    (ids::RELEASE_BONUS, "JP", "2020-03-01", "CD", 4, '7'),
];

fn release_json(index: usize, with_tracks: bool) -> Value {
    let (id, country, date, format, count, prefix) = RELEASES[index];
    let tracks: Vec<Value> = (0..count)
        .map(|i| {
            let p = prefix.to_string().repeat(8);
            json!({
                "id": format!("{p}-{}-4{}-8{}-{}{}", &p[..4], &p[..3], &p[..3], &prefix.to_string().repeat(11), i + 1),
                "position": i + 1, "number": (i + 1).to_string(), "title": ids::TITLES[i],
                "length": ids::LENGTHS_MS[i], "artist-credit": credit(),
                "recording": { "id": ids::RECORDINGS[i], "title": ids::TITLES[i], "length": ids::LENGTHS_MS[i] }
            })
        })
        .collect();
    let mut medium = json!({ "position": 1, "format": format, "track-count": count });
    if with_tracks {
        medium["tracks"] = Value::Array(tracks);
    }
    json!({
        "id": id, "title": "Test Pressing", "status": "Official", "country": country, "date": date,
        "artist-credit": credit(), "release-group": release_group(), "media": [medium]
    })
}

async fn search_artists() -> Json<Value> {
    Json(json!({ "artists": [{
        "id": ids::ARTIST, "name": "The Fixtures", "sort-name": "Fixtures, The",
        "disambiguation": "fictional test band", "country": "XW", "type": "Group", "score": 100
    }]}))
}

async fn release_groups() -> Json<Value> {
    Json(json!({ "release-groups": [release_group()] }))
}

async fn search_recordings() -> Json<Value> {
    let recordings: Vec<Value> = (0..3).map(recording_json).collect();
    Json(json!({ "recordings": recordings }))
}

fn recording_json(i: usize) -> Value {
    json!({
        "id": ids::RECORDINGS[i], "title": ids::TITLES[i], "length": ids::LENGTHS_MS[i],
        "artist-credit": credit(), "score": 100,
        "releases": [{ "id": ids::RELEASE_DIGITAL, "title": "Test Pressing", "status": "Official",
                       "release-group": release_group() }]
    })
}

async fn recording(Path(id): Path<String>) -> Response {
    match ids::RECORDINGS.iter().position(|r| *r == id) {
        Some(i) => Json(recording_json(i)).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn browse_releases(Query(query): Query<HashMap<String, String>>) -> Response {
    if query.get("release-group").map(String::as_str) != Some(ids::RELEASE_GROUP) {
        return Json(json!({ "releases": [] })).into_response();
    }
    let releases: Vec<Value> = (0..RELEASES.len())
        .map(|i| release_json(i, false))
        .collect();
    Json(json!({ "releases": releases })).into_response()
}

async fn release(Path(id): Path<String>) -> Response {
    match RELEASES.iter().position(|r| r.0 == id) {
        Some(i) => Json(release_json(i, true)).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
