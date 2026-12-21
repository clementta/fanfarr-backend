//! MusicBrainz client with rate limiting (1 req/s on the public API), a DB-backed response cache
//! and an optional self-hosted mirror; Cover Art Archive URLs. See ADR 0002.

mod model;

use std::time::{Duration, Instant};

use fanfarr_db::{Database, repo_catalog};
use tokio::sync::Mutex;

pub use model::{
    Artist, ArtistCreditPart, ArtistRef, Medium, Recording, RecordingRelease, Release,
    ReleaseGroup, Track, TrackRecording, credit_name,
};

pub const PUBLIC_MUSICBRAINZ: &str = "https://musicbrainz.org";
const PUBLIC_COVERART: &str = "https://coverartarchive.org";
const SEARCH_TTL: Duration = Duration::from_hours(24);
const LOOKUP_TTL: Duration = Duration::from_hours(7 * 24);
const MAX_ATTEMPTS: u32 = 3;

#[derive(Debug, thiserror::Error)]
pub enum MetadataError {
    #[error("not found on MusicBrainz")]
    NotFound,
    #[error("MusicBrainz request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("MusicBrainz returned HTTP {0}")]
    Status(u16),
    #[error("unexpected MusicBrainz response: {0}")]
    Decode(#[from] serde_json::Error),
    #[error(transparent)]
    Db(#[from] fanfarr_db::DbError),
}

#[derive(Debug, Clone)]
pub struct MusicBrainzConfig {
    /// `https://musicbrainz.org` or a mirror's base URL.
    pub base_url: String,
    /// Sent as `User-Agent`; MusicBrainz requires an application name and contact.
    pub user_agent: String,
    /// Minimum delay between requests. 1 s for the public server, zero for a mirror.
    pub min_interval: Duration,
    /// Cover Art Archive base URL (or a compatible proxy).
    pub coverart_url: String,
}

impl MusicBrainzConfig {
    pub fn new(base_url: Option<&str>, version: &str, contact: &str) -> Self {
        let base_url = base_url
            .unwrap_or(PUBLIC_MUSICBRAINZ)
            .trim_end_matches('/')
            .to_owned();
        let min_interval = if base_url == PUBLIC_MUSICBRAINZ {
            Duration::from_secs(1)
        } else {
            Duration::ZERO
        };
        Self {
            base_url,
            user_agent: format!("fanfarr/{version} ( {contact} )"),
            min_interval,
            coverart_url: PUBLIC_COVERART.to_owned(),
        }
    }
}

/// Cached, rate-limited MusicBrainz access.
#[derive(Debug)]
pub struct MusicBrainz {
    http: reqwest::Client,
    config: MusicBrainzConfig,
    db: Database,
    last_request: Mutex<Option<Instant>>,
}

/// Escape Lucene special characters so user input is searched literally.
fn lucene_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        if r#"+-&|!(){}[]^"~*?:\/"#.contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

impl MusicBrainz {
    pub fn new(db: Database, config: MusicBrainzConfig) -> Result<Self, MetadataError> {
        let http = reqwest::Client::builder()
            .user_agent(config.user_agent.clone())
            .timeout(Duration::from_secs(20))
            .build()?;
        Ok(Self {
            http,
            config,
            db,
            last_request: Mutex::new(None),
        })
    }

    /// GET a `/ws/2` resource as raw JSON, cache-first.
    async fn get(
        &self,
        path: &str,
        query: &[(&str, &str)],
        ttl: Duration,
    ) -> Result<String, MetadataError> {
        let mut params: Vec<(&str, &str)> = query.to_vec();
        params.push(("fmt", "json"));
        params.sort_unstable();
        let key = format!(
            "{path}?{}",
            params
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&")
        );
        let ttl_ms = i64::try_from(ttl.as_millis()).unwrap_or(i64::MAX);
        if let Some(hit) = repo_catalog::cache_get(&self.db, &key, ttl_ms).await? {
            return Ok(hit);
        }

        let url = format!("{}/ws/2/{path}", self.config.base_url);
        let mut attempt = 0;
        let body = loop {
            attempt += 1;
            self.throttle().await;
            let response = self.http.get(&url).query(&params).send().await?;
            let status = response.status();
            if status.is_success() {
                break response.text().await?;
            }
            if status == reqwest::StatusCode::NOT_FOUND {
                return Err(MetadataError::NotFound);
            }
            let retryable =
                status == reqwest::StatusCode::SERVICE_UNAVAILABLE || status.is_server_error();
            if !retryable || attempt >= MAX_ATTEMPTS {
                return Err(MetadataError::Status(status.as_u16()));
            }
            tracing::debug!(%status, attempt, "MusicBrainz busy, backing off");
            tokio::time::sleep(Duration::from_secs(u64::from(attempt))).await;
        };
        repo_catalog::cache_put(&self.db, &key, &body).await?;
        Ok(body)
    }

    async fn throttle(&self) {
        let mut last = self.last_request.lock().await;
        if let Some(previous) = *last {
            let wait = self.config.min_interval.saturating_sub(previous.elapsed());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
        *last = Some(Instant::now());
    }

    pub async fn search_artists(
        &self,
        query: &str,
        limit: u8,
    ) -> Result<Vec<Artist>, MetadataError> {
        let body = self
            .get(
                "artist",
                &[
                    ("query", &lucene_escape(query)),
                    ("limit", &limit.to_string()),
                ],
                SEARCH_TTL,
            )
            .await?;
        Ok(serde_json::from_str::<model::ArtistSearch>(&body)?.artists)
    }

    /// Albums and EPs (no singles, no compilations of other artists).
    pub async fn search_release_groups(
        &self,
        query: &str,
        limit: u8,
    ) -> Result<Vec<ReleaseGroup>, MetadataError> {
        let q = format!(
            "releasegroup:({}) AND (primarytype:album OR primarytype:ep)",
            lucene_escape(query)
        );
        let body = self
            .get(
                "release-group",
                &[("query", &q), ("limit", &limit.to_string())],
                SEARCH_TTL,
            )
            .await?;
        Ok(serde_json::from_str::<model::ReleaseGroupList>(&body)?.release_groups)
    }

    pub async fn search_recordings(
        &self,
        query: &str,
        limit: u8,
    ) -> Result<Vec<Recording>, MetadataError> {
        let q = format!("recording:({}) AND status:official", lucene_escape(query));
        let body = self
            .get(
                "recording",
                &[("query", &q), ("limit", &limit.to_string())],
                SEARCH_TTL,
            )
            .await?;
        Ok(serde_json::from_str::<model::RecordingSearch>(&body)?.recordings)
    }

    /// An artist's albums and EPs.
    pub async fn artist_release_groups(
        &self,
        artist_mbid: &str,
    ) -> Result<Vec<ReleaseGroup>, MetadataError> {
        let body = self
            .get(
                "release-group",
                &[
                    ("artist", artist_mbid),
                    ("type", "album|ep"),
                    ("limit", "100"),
                ],
                LOOKUP_TTL,
            )
            .await?;
        Ok(serde_json::from_str::<model::ReleaseGroupList>(&body)?.release_groups)
    }

    /// Every edition of a release group, with medium formats and track counts (no tracklists).
    pub async fn release_group_releases(
        &self,
        release_group_mbid: &str,
    ) -> Result<Vec<Release>, MetadataError> {
        let body = self
            .get(
                "release",
                &[
                    ("release-group", release_group_mbid),
                    ("inc", "media"),
                    ("limit", "100"),
                ],
                LOOKUP_TTL,
            )
            .await?;
        Ok(serde_json::from_str::<model::ReleaseList>(&body)?.releases)
    }

    /// One edition with its full tracklist.
    /// Front cover of a release group (`size`: 250, 500 or 1200).
    pub fn release_group_cover_url(&self, release_group_mbid: &str, size: u16) -> String {
        format!(
            "{}/release-group/{release_group_mbid}/front-{size}",
            self.config.coverart_url
        )
    }

    /// Front cover of a specific release.
    pub fn release_cover_url(&self, release_mbid: &str, size: u16) -> String {
        format!(
            "{}/release/{release_mbid}/front-{size}",
            self.config.coverart_url
        )
    }

    /// The MusicBrainz server in use (public or mirror).
    pub fn base_url(&self) -> &str {
        &self.config.base_url
    }

    pub async fn release(&self, release_mbid: &str) -> Result<Release, MetadataError> {
        let body = self
            .get(
                &format!("release/{release_mbid}"),
                &[("inc", "recordings+artist-credits+release-groups")],
                LOOKUP_TTL,
            )
            .await?;
        Ok(serde_json::from_str(&body)?)
    }

    /// A recording with the releases it appears on.
    pub async fn recording(&self, recording_mbid: &str) -> Result<Recording, MetadataError> {
        let body = self
            .get(
                &format!("recording/{recording_mbid}"),
                &[("inc", "releases+release-groups+artist-credits")],
                LOOKUP_TTL,
            )
            .await?;
        Ok(serde_json::from_str(&body)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_lucene_syntax() {
        assert_eq!(
            lucene_escape("AC/DC: Back (in) Black!"),
            r"AC\/DC\: Back \(in\) Black\!"
        );
    }

    #[test]
    fn public_server_is_throttled_mirror_is_not() {
        assert_eq!(
            MusicBrainzConfig::new(None, "1", "x").min_interval,
            Duration::from_secs(1)
        );
        assert_eq!(
            MusicBrainzConfig::new(Some("http://mirror:5000/"), "1", "x").base_url,
            "http://mirror:5000"
        );
        assert!(
            MusicBrainzConfig::new(Some("http://mirror:5000"), "1", "x")
                .min_interval
                .is_zero()
        );
    }
}
