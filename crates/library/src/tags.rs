//! Reading facts from audio files and writing MusicBrainz tags with `lofty`.

use std::path::Path;

use fanfarr_domain::matching::FileFacts;
use lofty::config::WriteOptions;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::*;
use lofty::tag::Tag;

use crate::LibraryError;

/// What a file says about itself.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AudioInfo {
    pub facts: FileFacts,
    pub duration_ms: u64,
    /// Lowercase extension, e.g. `flac`.
    pub format: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// `MUSICBRAINZ_RELEASETRACKID`: the release track this file is.
    pub track_mbid: Option<String>,
    /// `MUSICBRAINZ_ALBUMID`.
    pub release_mbid: Option<String>,
}

fn read_error(path: &Path, e: impl std::fmt::Display) -> LibraryError {
    LibraryError::Read {
        path: path.display().to_string(),
        detail: e.to_string(),
    }
}

/// Read tags and duration.
///
/// # Errors
///
/// Not an audio file lofty understands, or unreadable.
pub fn read(path: &Path) -> Result<AudioInfo, LibraryError> {
    let file = lofty::read_from_path(path).map_err(|e| read_error(path, e))?;
    let duration_ms = u64::try_from(file.properties().duration().as_millis()).unwrap_or(u64::MAX);
    let tag = file.primary_tag().or_else(|| file.first_tag());
    let text = |key: ItemKey| {
        tag.and_then(|t| t.get_string(key))
            .map(str::to_owned)
            .filter(|s| !s.trim().is_empty())
    };
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(AudioInfo {
        facts: FileFacts {
            stem,
            title: text(ItemKey::TrackTitle),
            track_number: tag.and_then(Accessor::track),
            disc_number: tag.and_then(Accessor::disk),
            duration_ms: Some(duration_ms),
            recording_mbid: text(ItemKey::MusicBrainzRecordingId),
        },
        duration_ms,
        format: path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default(),
        artist: text(ItemKey::TrackArtist),
        album: text(ItemKey::AlbumTitle),
        track_mbid: text(ItemKey::MusicBrainzTrackId),
        release_mbid: text(ItemKey::MusicBrainzReleaseId),
    })
}

/// Everything fanfarr writes into a file (ADR 0006).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrackTags {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub date: Option<String>,
    pub track: u32,
    pub track_total: u32,
    pub disc: u32,
    pub disc_total: u32,
    pub recording_mbid: String,
    pub track_mbid: String,
    pub release_mbid: String,
    pub release_group_mbid: String,
    pub album_artist_mbid: Option<String>,
    pub release_type: Option<String>,
    pub country: Option<String>,
}

/// Replace the file's tags with `tags` (other fields are dropped) and embed `cover` (JPEG).
///
/// # Errors
///
/// Unsupported or unwritable file.
pub fn write(path: &Path, tags: &TrackTags, cover: Option<&[u8]>) -> Result<(), LibraryError> {
    let write_error = |e: &dyn std::fmt::Display| LibraryError::Write {
        path: path.display().to_string(),
        detail: e.to_string(),
    };
    let file = lofty::read_from_path(path).map_err(|e| read_error(path, e))?;
    let mut tag = Tag::new(file.primary_tag_type());
    tag.set_title(tags.title.clone());
    tag.set_artist(tags.artist.clone());
    tag.set_album(tags.album.clone());
    tag.set_track(tags.track);
    tag.set_track_total(tags.track_total);
    tag.set_disk(tags.disc);
    tag.set_disk_total(tags.disc_total);
    let mut text = |key: ItemKey, value: &str| {
        if !value.is_empty() {
            tag.insert_text(key, value.to_owned());
        }
    };
    text(ItemKey::AlbumArtist, &tags.album_artist);
    text(
        ItemKey::RecordingDate,
        tags.date.as_deref().unwrap_or_default(),
    );
    text(ItemKey::MusicBrainzRecordingId, &tags.recording_mbid);
    text(ItemKey::MusicBrainzTrackId, &tags.track_mbid);
    text(ItemKey::MusicBrainzReleaseId, &tags.release_mbid);
    text(ItemKey::MusicBrainzReleaseGroupId, &tags.release_group_mbid);
    text(
        ItemKey::MusicBrainzReleaseArtistId,
        tags.album_artist_mbid.as_deref().unwrap_or_default(),
    );
    text(
        ItemKey::MusicBrainzReleaseType,
        tags.release_type.as_deref().unwrap_or_default(),
    );
    text(
        ItemKey::ReleaseCountry,
        tags.country.as_deref().unwrap_or_default(),
    );
    if let Some(cover) = cover {
        tag.push_picture(
            Picture::unchecked(cover.to_vec())
                .pic_type(PictureType::CoverFront)
                .mime_type(MimeType::Jpeg)
                .build(),
        );
    }
    // Remove what was there (including other tag formats), then write ours.
    for existing in file.tags() {
        existing
            .tag_type()
            .remove_from_path(path, WriteOptions::default())
            .map_err(|e| write_error(&e))?;
    }
    tag.save_to_path(path, WriteOptions::default())
        .map_err(|e| write_error(&e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_rewrites_tags_on_a_minimal_flac() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("01 - Opening Groove.flac");
        std::fs::write(&path, fake_providers::flac(200_000)).unwrap();

        let before = read(&path).unwrap();
        assert_eq!(before.duration_ms, 200_000);
        assert_eq!(before.facts.stem, "01 - Opening Groove");
        assert_eq!(before.facts.title, None);

        let tags = TrackTags {
            title: "Opening Groove".into(),
            artist: "The Fixtures".into(),
            album: "Test Pressing".into(),
            album_artist: "The Fixtures".into(),
            date: Some("2020-01-01".into()),
            track: 1,
            track_total: 3,
            disc: 1,
            disc_total: 1,
            recording_mbid: "rec".into(),
            track_mbid: "trk".into(),
            release_mbid: "rel".into(),
            release_group_mbid: "rg".into(),
            ..TrackTags::default()
        };
        write(&path, &tags, Some(&fake_providers::jpeg())).unwrap();
        let after = read(&path).unwrap();
        assert_eq!(after.facts.title.as_deref(), Some("Opening Groove"));
        assert_eq!(after.facts.track_number, Some(1));
        assert_eq!(after.facts.recording_mbid.as_deref(), Some("rec"));
        assert_eq!(after.track_mbid.as_deref(), Some("trk"));
        assert_eq!(after.release_mbid.as_deref(), Some("rel"));
        assert_eq!(after.duration_ms, 200_000);
        let pictures = lofty::read_from_path(&path)
            .unwrap()
            .primary_tag()
            .unwrap()
            .pictures()
            .len();
        assert_eq!(pictures, 1);
    }
}
