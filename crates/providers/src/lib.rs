//! Indexers (search → candidates) and download clients (add / pause / resume / status), ADR 0004.
//!
//! Implementations are plain structs behind small enums rather than trait objects: the set is
//! closed, settings are typed JSON per implementation, and dispatch stays obvious.

mod error;
pub mod notify;
pub mod qbittorrent;
pub mod settings;
pub mod torznab;
pub mod ytdlp;

use std::time::Duration;

pub use error::ProviderError;
pub use notify::{Notification, NotifierSettings};
pub use settings::{DownloadClientSettings, IndexerSettings, SECRET_MASK};

/// Where a candidate can be fetched from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Torrent,
    Youtube,
}

/// One search result, before scoring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseCandidate {
    pub source: SourceKind,
    pub title: String,
    /// Magnet, `.torrent` link or video URL.
    pub url: String,
    pub info_hash: Option<String>,
    pub size_bytes: Option<u64>,
    pub seeders: Option<u32>,
    pub duration_ms: Option<u64>,
    pub channel: Option<String>,
}

/// What to search for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub artist: String,
    /// Album title, or track title for track searches.
    pub title: String,
    pub year: Option<String>,
}

/// Shared outbound HTTP client: rustls, a user agent, sane timeouts.
///
/// # Errors
///
/// If the TLS backend cannot be initialised.
pub fn http_client(user_agent: &str) -> Result<reqwest::Client, ProviderError> {
    Ok(reqwest::Client::builder()
        .user_agent(user_agent)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .build()?)
}
