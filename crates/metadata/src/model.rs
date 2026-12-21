//! Subset of the MusicBrainz JSON web service (`/ws/2`) used by fanfarr.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ArtistCreditPart {
    pub name: String,
    #[serde(default)]
    pub joinphrase: String,
    pub artist: ArtistRef,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ArtistRef {
    pub id: String,
    pub name: String,
}

/// Render an artist credit the way MusicBrainz displays it ("A feat. B").
pub fn credit_name(credit: &[ArtistCreditPart]) -> String {
    let mut name = String::new();
    for part in credit {
        name.push_str(&part.name);
        name.push_str(&part.joinphrase);
    }
    name
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Artist {
    pub id: String,
    pub name: String,
    #[serde(rename = "sort-name")]
    pub sort_name: String,
    #[serde(default)]
    pub disambiguation: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub score: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ReleaseGroup {
    pub id: String,
    pub title: String,
    #[serde(default, rename = "primary-type")]
    pub primary_type: Option<String>,
    #[serde(default, rename = "secondary-types")]
    pub secondary_types: Vec<String>,
    #[serde(default, rename = "first-release-date")]
    pub first_release_date: Option<String>,
    #[serde(default, rename = "artist-credit")]
    pub artist_credit: Vec<ArtistCreditPart>,
    #[serde(default)]
    pub score: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct RecordingRelease {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, rename = "release-group")]
    pub release_group: Option<ReleaseGroup>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Recording {
    pub id: String,
    pub title: String,
    /// Milliseconds.
    #[serde(default)]
    pub length: Option<u64>,
    #[serde(default, rename = "artist-credit")]
    pub artist_credit: Vec<ArtistCreditPart>,
    #[serde(default)]
    pub releases: Vec<RecordingRelease>,
    #[serde(default)]
    pub score: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Track {
    pub id: String,
    pub position: u32,
    pub title: String,
    #[serde(default)]
    pub length: Option<u64>,
    #[serde(default, rename = "artist-credit")]
    pub artist_credit: Vec<ArtistCreditPart>,
    pub recording: TrackRecording,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct TrackRecording {
    pub id: String,
    #[serde(default)]
    pub length: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Medium {
    pub position: u32,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(rename = "track-count")]
    pub track_count: u32,
    #[serde(default)]
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Release {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default, rename = "artist-credit")]
    pub artist_credit: Vec<ArtistCreditPart>,
    #[serde(default, rename = "release-group")]
    pub release_group: Option<ReleaseGroup>,
    #[serde(default)]
    pub media: Vec<Medium>,
}

impl Release {
    pub fn track_count(&self) -> u32 {
        self.media.iter().map(|m| m.track_count).sum()
    }

    pub fn formats(&self) -> Vec<String> {
        self.media.iter().filter_map(|m| m.format.clone()).collect()
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ArtistSearch {
    pub artists: Vec<Artist>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ReleaseGroupList {
    #[serde(rename = "release-groups")]
    pub release_groups: Vec<ReleaseGroup>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RecordingSearch {
    pub recordings: Vec<Recording>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ReleaseList {
    pub releases: Vec<Release>,
}
