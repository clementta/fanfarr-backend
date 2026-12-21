use std::collections::HashMap;

use axum::Router;
use axum::extract::Query;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;

const CAPS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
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

/// The fake indexer's releases: (title, size, seeders, info hash).
pub const RELEASES: [(&str, u64, u32, &str); 4] = [
    (
        "The Fixtures - Test Pressing (2020) [FLAC]",
        61_000_000,
        25,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    ),
    (
        "The Fixtures - Test Pressing (2020) [MP3 320]",
        25_000_000,
        40,
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    ),
    (
        "The Fixtures - Test Pressing [FLAC]",
        2_000_000,
        100,
        "cccccccccccccccccccccccccccccccccccccccc",
    ),
    (
        "The Fixtures - Test Pressing (Live) [FLAC]",
        70_000_000,
        9,
        "dddddddddddddddddddddddddddddddddddddddd",
    ),
];

pub(crate) fn router() -> Router {
    Router::new().route("/torznab/api", get(api))
}

async fn api(Query(params): Query<HashMap<String, String>>) -> impl IntoResponse {
    let xml = |body: String| ([(header::CONTENT_TYPE, "application/xml")], body);
    if params.get("apikey").is_some_and(|k| k == "bad") {
        return xml(r#"<?xml version="1.0" encoding="UTF-8"?><error code="100" description="Invalid API Key"/>"#.into());
    }
    if params.get("t").map(String::as_str) == Some("caps") {
        return xml(CAPS.into());
    }
    let text = ["q", "artist", "album"]
        .iter()
        .filter_map(|k| params.get(*k))
        .map(|v| v.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    let items = if text.contains("test pressing") || text.contains("fixtures") {
        let mut items = String::new();
        for (title, size, seeders, hash) in RELEASES {
            use std::fmt::Write as _;
            let _ = write!(
                items,
                r#"<item><title>{title}</title><guid>{hash}</guid><link>http://fake/dl/{hash}.torrent</link><size>{size}</size>
<enclosure url="http://fake/dl/{hash}.torrent" length="{size}" type="application/x-bittorrent"/>
<torznab:attr name="seeders" value="{seeders}"/><torznab:attr name="infohash" value="{hash}"/>
<torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{hash}&amp;dn=fixtures"/></item>"#
            );
        }
        items
    } else {
        String::new()
    };
    xml(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><rss version="2.0" xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><title>fake</title>{items}</channel></rss>"#
    ))
}
