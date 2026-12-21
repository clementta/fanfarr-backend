//! Automatic edition (MusicBrainz release) selection for an album request (ADR 0003).

use std::collections::HashMap;

/// What the picker needs to know about one release of a release group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseSummary {
    pub mbid: String,
    /// `Official`, `Promotion`, `Bootleg`, …
    pub status: Option<String>,
    pub country: Option<String>,
    /// `YYYY`, `YYYY-MM` or `YYYY-MM-DD`.
    pub date: Option<String>,
    /// Medium formats, e.g. `["CD"]`, `["Digital Media"]`, `["12\" Vinyl", "12\" Vinyl"]`.
    pub formats: Vec<String>,
    pub track_count: u32,
}

/// User preferences that influence the choice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditionPreferences {
    /// ISO 3166-1 alpha-2 country, or `XW` (worldwide).
    pub preferred_country: Option<String>,
}

const PREFERRED_FORMATS: [&str; 2] = ["Digital Media", "CD"];

/// Pick the best edition, or `None` when there is no release at all.
///
/// Ranking, most important first: official status; digital or CD formats only; the most common
/// track count in the group (filters out bonus-track and abridged editions); the preferred
/// country (or worldwide); the earliest date; then the MBID for a stable tie-break.
pub fn pick_edition<'a>(
    releases: &'a [ReleaseSummary],
    preferences: &EditionPreferences,
) -> Option<&'a ReleaseSummary> {
    let mut counts: HashMap<u32, usize> = HashMap::new();
    for release in releases {
        *counts.entry(release.track_count).or_default() += 1;
    }
    let common_track_count = counts
        .iter()
        .max_by(|(a_tracks, a_n), (b_tracks, b_n)| a_n.cmp(b_n).then(b_tracks.cmp(a_tracks)))
        .map(|(tracks, _)| *tracks);

    releases.iter().min_by(|a, b| {
        rank(a, preferences, common_track_count)
            .cmp(&rank(b, preferences, common_track_count))
            .then_with(|| date_key(a).cmp(&date_key(b)))
            .then_with(|| a.mbid.cmp(&b.mbid))
    })
}

/// Lower is better. Booleans are "is not good", so `false` sorts first.
fn rank(release: &ReleaseSummary, prefs: &EditionPreferences, common: Option<u32>) -> [bool; 4] {
    let official = release.status.as_deref() == Some("Official");
    let good_format = !release.formats.is_empty()
        && release
            .formats
            .iter()
            .all(|f| PREFERRED_FORMATS.contains(&f.as_str()));
    let common_count = Some(release.track_count) == common;
    let country = match (&prefs.preferred_country, &release.country) {
        (Some(wanted), Some(actual)) => wanted == actual || actual == "XW",
        (None, Some(actual)) => actual == "XW",
        _ => false,
    };
    [!official, !good_format, !common_count, !country]
}

/// Undated releases sort last.
fn date_key(release: &ReleaseSummary) -> (bool, &str) {
    match release.date.as_deref() {
        Some(date) if !date.is_empty() => (false, date),
        _ => (true, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(
        mbid: &str,
        status: &str,
        country: &str,
        date: &str,
        format: &str,
        tracks: u32,
    ) -> ReleaseSummary {
        ReleaseSummary {
            mbid: mbid.into(),
            status: Some(status.into()),
            country: Some(country.into()),
            date: Some(date.into()),
            formats: vec![format.into()],
            track_count: tracks,
        }
    }

    #[test]
    fn empty_group_has_no_edition() {
        assert!(pick_edition(&[], &EditionPreferences::default()).is_none());
    }

    #[test]
    fn prefers_official_common_tracklist_cd_or_digital() {
        let releases = [
            release("bootleg", "Bootleg", "XW", "1996", "CD", 12),
            release("vinyl", "Official", "GB", "1997-05-21", "12\" Vinyl", 12),
            release("bonus", "Official", "JP", "1997-05-28", "CD", 13),
            release("cd-gb", "Official", "GB", "1997-05-21", "CD", 12),
            release("cd-us", "Official", "US", "1997-07-01", "CD", 12),
        ];
        let picked = pick_edition(&releases, &EditionPreferences::default()).unwrap();
        assert_eq!(picked.mbid, "cd-gb", "earliest official 12-track CD");
    }

    #[test]
    fn preferred_country_beats_date() {
        let releases = [
            release("gb", "Official", "GB", "1997-05-21", "CD", 12),
            release("us", "Official", "US", "1997-07-01", "CD", 12),
        ];
        let prefs = EditionPreferences {
            preferred_country: Some("US".into()),
        };
        assert_eq!(pick_edition(&releases, &prefs).unwrap().mbid, "us");
    }

    #[test]
    fn undated_releases_lose_ties() {
        let mut undated = release("undated", "Official", "XW", "", "Digital Media", 10);
        undated.date = None;
        let dated = release("dated", "Official", "XW", "2020", "Digital Media", 10);
        let releases = [undated, dated];
        assert_eq!(
            pick_edition(&releases, &EditionPreferences::default())
                .unwrap()
                .mbid,
            "dated"
        );
    }
}
