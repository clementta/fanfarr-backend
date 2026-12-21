//! Fake external services (ADR 0013). All data is fictional ("The Fixtures").
//!
//! - MusicBrainz `/ws/2/…`
//! - Torznab `/torznab/api`
//! - qBittorrent `/qbittorrent/api/v2/…` (stateful; writes FLAC files on completion)
//! - `yt-dlp`: a shell script installed with [`ytdlp::install`]

pub mod acoustid;
mod audio;
mod musicbrainz;
mod notify;
mod qbittorrent;
mod torznab;
pub mod ytdlp;

use std::net::SocketAddr;

use axum::Router;

pub use acoustid as fpcalc;
pub use audio::{flac, jpeg};
pub use musicbrainz::ids;
pub use torznab::RELEASES as TORZNAB_RELEASES;

/// All fakes on one router.
pub fn router() -> Router {
    Router::new()
        .merge(musicbrainz::router())
        .merge(torznab::router())
        .merge(qbittorrent::router())
        .merge(acoustid::router())
        .merge(notify::router())
        .route(
            "/coverart/release/{mbid}/front-500",
            axum::routing::get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "image/jpeg")],
                    audio::jpeg(),
                )
            }),
        )
        .route(
            "/coverart/release-group/{mbid}/{size}",
            axum::routing::get(
                |axum::extract::Path((mbid, _size)): axum::extract::Path<(String, String)>| async move {
                    (
                        [(axum::http::header::CONTENT_TYPE, "image/svg+xml")],
                        cover_svg(&mbid),
                    )
                },
            ),
        )
}

/// A deterministic abstract cover for browsers (screenshots, e2e).
fn cover_svg(mbid: &str) -> String {
    let hue = mbid
        .bytes()
        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)))
        % 360;
    let hue2 = (hue + 50) % 360;
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1">
<stop offset="0" stop-color="hsl({hue},65%,45%)"/><stop offset="1" stop-color="hsl({hue2},70%,25%)"/>
</linearGradient></defs>
<rect width="100" height="100" fill="url(#g)"/>
<circle cx="50" cy="50" r="30" fill="none" stroke="rgba(255,255,255,.35)" stroke-width="1.5"/>
<circle cx="50" cy="50" r="18" fill="none" stroke="rgba(255,255,255,.25)" stroke-width="1"/>
<circle cx="50" cy="50" r="4" fill="rgba(255,255,255,.6)"/>
</svg>"#
    )
}

/// Serve the fakes on an ephemeral localhost port; returns the base URL.
///
/// # Panics
///
/// If no localhost port can be bound (test environment problem).
pub async fn spawn() -> String {
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind fake providers");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(listener, router())
            .await
            .expect("fake providers server");
    });
    format!("http://{addr}")
}
