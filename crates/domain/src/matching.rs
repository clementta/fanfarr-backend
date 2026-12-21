//! Match downloaded files to the tracks of an edition (ADR 0006).
//!
//! Each file/track pair gets a cost from tags, filename, track number and duration; pairs are
//! assigned cheapest first, one to one. Pairs above [`MAX_COST`] are left unmatched (AcoustID
//! fingerprinting or manual review handles those).

use crate::scoring::similarity;

/// What we know about a file without fingerprinting it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileFacts {
    /// File name without extension.
    pub stem: String,
    pub title: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub duration_ms: Option<u64>,
    /// `MUSICBRAINZ_TRACKID` (a recording MBID) when tagged.
    pub recording_mbid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackFacts {
    pub mbid: String,
    pub recording_mbid: String,
    pub disc: u32,
    pub position: u32,
    pub title: String,
    pub length_ms: Option<u64>,
}

/// Above this a pair is not trusted.
pub const MAX_COST: u32 = 60;
/// Durations within this are "equal".
const DURATION_TOLERANCE_MS: u64 = 3_000;

/// Cost (0 = certain) of assigning `file` to `track`.
pub fn cost(file: &FileFacts, track: &TrackFacts, multi_disc: bool) -> u32 {
    if file.recording_mbid.as_deref() == Some(track.recording_mbid.as_str()) {
        return 0;
    }
    let mut cost = 0;

    // Title from tags, else the filename (which usually contains it).
    let title_score = file
        .title
        .as_deref()
        .map_or(0, |t| similarity(&track.title, t))
        .max(similarity(&track.title, &file.stem));
    cost += (100 - title_score) / 2; // 0–50

    // Track number from tags, else a leading number in the filename ("03 - …", "1-03 …").
    let number = file.track_number.or_else(|| leading_number(&file.stem));
    let disc_ok = !multi_disc || file.disc_number.is_none_or(|d| d == track.disc);
    match number {
        Some(n) if n == track.position && disc_ok => {}
        Some(n) if multi_disc && n == track.disc * 100 + track.position => {}
        Some(_) => cost += 25,
        None => cost += 10,
    }

    match (file.duration_ms, track.length_ms) {
        (Some(a), Some(b)) => {
            let diff = a.abs_diff(b);
            if diff > 10 * DURATION_TOLERANCE_MS {
                // Half a minute off: a different version (extended, live, radio edit).
                cost += 100;
            } else if diff > DURATION_TOLERANCE_MS {
                // 10 points per extra 3 s, capped.
                cost += u32::try_from((diff / DURATION_TOLERANCE_MS) * 10)
                    .unwrap_or(u32::MAX)
                    .min(60);
            }
        }
        _ => cost += 5,
    }
    cost
}

/// `"03 - Title"` → 3, `"1-03 Title"` → 103, `"Title"` → None.
fn leading_number(stem: &str) -> Option<u32> {
    let digits: String = stem
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .filter(char::is_ascii_digit)
        .collect();
    if digits.is_empty() || digits.len() > 4 {
        None
    } else {
        digits.parse().ok()
    }
}

/// One accepted pairing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub file: usize,
    pub track: usize,
    pub cost: u32,
}

/// Assign files to tracks one to one, cheapest pairs first; returns accepted pairs.
pub fn assign(files: &[FileFacts], tracks: &[TrackFacts]) -> Vec<Match> {
    let multi_disc = tracks.iter().any(|t| t.disc > 1);
    let mut pairs: Vec<Match> = files
        .iter()
        .enumerate()
        .flat_map(|(fi, f)| {
            tracks.iter().enumerate().map(move |(ti, t)| Match {
                file: fi,
                track: ti,
                cost: cost(f, t, multi_disc),
            })
        })
        .filter(|m| m.cost <= MAX_COST)
        .collect();
    pairs.sort_by_key(|m| (m.cost, m.track, m.file));
    let mut used_files = vec![false; files.len()];
    let mut used_tracks = vec![false; tracks.len()];
    let mut out = Vec::new();
    for m in pairs {
        if !used_files[m.file] && !used_tracks[m.track] {
            used_files[m.file] = true;
            used_tracks[m.track] = true;
            out.push(m);
        }
    }
    out.sort_by_key(|m| m.track);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(n: u32, title: &str, secs: u64) -> TrackFacts {
        TrackFacts {
            mbid: format!("t{n}"),
            recording_mbid: format!("r{n}"),
            disc: 1,
            position: n,
            title: title.into(),
            length_ms: Some(secs * 1000),
        }
    }

    fn file(stem: &str, secs: u64) -> FileFacts {
        FileFacts {
            stem: stem.into(),
            duration_ms: Some(secs * 1000),
            ..FileFacts::default()
        }
    }

    fn album() -> Vec<TrackFacts> {
        vec![
            track(1, "Opening Groove", 200),
            track(2, "Middle Eight", 180),
            track(3, "Run-out", 240),
        ]
    }

    #[test]
    fn matches_by_filename_number_and_duration_regardless_of_order() {
        let files = vec![
            file("03 - Run-out", 240),
            file("01 - Opening Groove", 201),
            file("02 - Middle Eight", 180),
        ];
        let m = assign(&files, &album());
        assert_eq!(
            m.iter().map(|m| (m.file, m.track)).collect::<Vec<_>>(),
            vec![(1, 0), (2, 1), (0, 2)]
        );
        assert!(m.iter().all(|m| m.cost <= 5), "{m:?}");
    }

    #[test]
    fn mbid_tags_win_and_bad_files_stay_unmatched() {
        let tagged = FileFacts {
            recording_mbid: Some("r2".into()),
            ..file("track", 999)
        };
        let junk = file("interview bonus", 900);
        let m = assign(&[junk, tagged], &album());
        assert_eq!(
            m,
            vec![Match {
                file: 1,
                track: 1,
                cost: 0
            }]
        );
    }

    #[test]
    fn youtube_file_with_id_name_matches_on_tag_title_and_duration() {
        let yt = FileFacts {
            stem: "fx1".into(),
            title: Some("Opening Groove".into()),
            duration_ms: Some(200_500),
            ..FileFacts::default()
        };
        let m = assign(&[yt], &album());
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].track, 0);
    }

    #[test]
    fn wrong_duration_is_penalised() {
        let same_title_long = file("01 - Opening Groove (Extended Mix)", 420);
        assert!(cost(&same_title_long, &album()[0], false) > MAX_COST);
    }

    #[test]
    fn multi_disc_numbers() {
        let tracks = vec![
            TrackFacts {
                disc: 1,
                position: 1,
                ..track(1, "A", 100)
            },
            TrackFacts {
                disc: 2,
                position: 1,
                ..track(2, "B", 100)
            },
        ];
        let files = vec![file("201 - B", 100), file("101 - A", 100)];
        let m = assign(&files, &tracks);
        assert_eq!(
            m.iter().map(|m| (m.file, m.track)).collect::<Vec<_>>(),
            vec![(1, 0), (0, 1)]
        );
        assert_eq!(leading_number("1-03 Title"), Some(103));
        assert_eq!(leading_number("Title"), None);
    }
}
