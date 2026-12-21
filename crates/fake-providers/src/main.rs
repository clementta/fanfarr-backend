//! Fake external services for integration tests and frontend e2e (ADR 0013).
//!
//! Serves on `FAKE_PROVIDERS_BIND` (default `127.0.0.1:8690`):
//! - `/torznab/api?t=caps` — Torznab capabilities document
//! - `/qbittorrent/api/v2/app/webapiVersion` — qBittorrent Web API version
//!
//! Search results, torrent state and a fake `yt-dlp` script are added alongside the provider
//! implementations they exercise.

use std::net::SocketAddr;

use axum::Router;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;

const TORZNAB_CAPS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<caps>
  <server title="fanfarr fake torznab"/>
  <searching>
    <search available="yes" supportedParams="q"/>
    <music-search available="yes" supportedParams="q,artist,album,year"/>
  </searching>
  <categories>
    <category id="3000" name="Audio">
      <subcat id="3010" name="Audio/MP3"/>
      <subcat id="3040" name="Audio/Lossless"/>
    </category>
  </categories>
</caps>
"#;

async fn torznab_caps() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/xml")], TORZNAB_CAPS)
}

async fn qbittorrent_version() -> &'static str {
    "2.11.4"
}

fn app() -> Router {
    Router::new()
        .route("/torznab/api", get(torznab_caps))
        .route(
            "/qbittorrent/api/v2/app/webapiVersion",
            get(qbittorrent_version),
        )
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let bind: SocketAddr = std::env::var("FAKE_PROVIDERS_BIND")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 8690)));
    let listener = tokio::net::TcpListener::bind(bind).await?;
    eprintln!("fake-providers listening on http://{bind}");
    axum::serve(listener, app()).await
}
