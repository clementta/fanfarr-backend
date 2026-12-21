//! Candidate selection: hard rejections, then a score (ADR 0005).
//!
//! Every rule is a small pure function so it can be unit-tested and explained in the UI.

use serde::{Deserialize, Serialize};

/// Where a candidate comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Torrent,
    Youtube,
}

/// Audio format family, best first in the default profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    #[serde(rename = "flac_24")]
    Flac24,
    Flac,
    Alac,
    #[serde(rename = "mp3_v0")]
    Mp3V0,
    #[serde(rename = "mp3_320")]
    Mp3_320,
    Mp3,
    Aac,
    Opus,
    Unknown,
}

impl Format {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Flac24 => "flac_24",
            Self::Flac => "flac",
            Self::Alac => "alac",
            Self::Mp3V0 => "mp3_v0",
            Self::Mp3_320 => "mp3_320",
            Self::Mp3 => "mp3",
            Self::Aac => "aac",
            Self::Opus => "opus",
            Self::Unknown => "unknown",
        }
    }

    /// Guess the format from a release title such as `Artist - Album (2020) [FLAC 24-96]`.
    pub fn detect(title: &str) -> Self {
        let t = title.to_ascii_lowercase();
        let has = |needle: &str| t.contains(needle);
        if has("flac") || has("lossless") {
            if has("24bit")
                || has("24-bit")
                || has("24 bit")
                || has("24-96")
                || has("24-192")
                || has("24-48")
                || has("hi-res")
            {
                Self::Flac24
            } else {
                Self::Flac
            }
        } else if has("alac") {
            Self::Alac
        } else if has("v0") {
            Self::Mp3V0
        } else if has("320") {
            Self::Mp3_320
        } else if has("mp3") {
            Self::Mp3
        } else if has("aac") || has("m4a") {
            Self::Aac
        } else if has("opus") {
            Self::Opus
        } else {
            Self::Unknown
        }
    }

    /// Minimum plausible bytes per second of audio, to catch fakes and mislabelled releases.
    const fn min_bytes_per_second(self) -> u64 {
        match self {
            Self::Flac24 => 60_000,
            Self::Flac | Self::Alac => 40_000,
            Self::Mp3V0 | Self::Mp3_320 => 20_000,
            Self::Mp3 | Self::Aac | Self::Opus | Self::Unknown => 8_000,
        }
    }
}

/// User preferences for picking candidates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityProfile {
    /// Acceptable formats, best first. Formats not listed are rejected.
    pub formats: Vec<Format>,
    /// Fall back to YouTube per missing track.
    pub allow_youtube: bool,
    /// Torrents with fewer seeders are rejected.
    pub min_seeders: u32,
    /// Minimum score (0–100) to grab without review.
    pub auto_grab_threshold: u32,
}

impl Default for QualityProfile {
    fn default() -> Self {
        Self {
            formats: vec![
                Format::Flac24,
                Format::Flac,
                Format::Alac,
                Format::Mp3V0,
                Format::Mp3_320,
                Format::Opus,
                Format::Aac,
                Format::Unknown,
            ],
            allow_youtube: true,
            min_seeders: 1,
            auto_grab_threshold: 60,
        }
    }
}

/// What a candidate claims to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub source: Source,
    pub title: String,
    pub size_bytes: Option<u64>,
    pub seeders: Option<u32>,
    /// YouTube only.
    pub duration_ms: Option<u64>,
    /// YouTube channel name.
    pub channel: Option<String>,
}

/// What we want.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub artist: String,
    /// Album title for album searches; track title for YouTube.
    pub title: String,
    pub year: Option<String>,
    /// Total length of what we want (album or track).
    pub duration_ms: Option<u64>,
    /// Album searches: the tracklist's track count.
    pub track_count: Option<u32>,
}

/// Why a candidate was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "rule", rename_all = "snake_case")]
pub enum Rejection {
    Blocklisted,
    FormatNotAllowed { format: Format },
    NotEnoughSeeders { seeders: u32, minimum: u32 },
    SizeImplausible { size_bytes: u64, minimum: u64 },
    TitleMismatch { similarity: u32 },
    UnwantedVariant { word: String },
    DurationMismatch { difference_ms: u64 },
    YoutubeNotAllowed,
}

impl Rejection {
    /// One-line explanation for the UI.
    pub fn describe(&self) -> String {
        match self {
            Self::Blocklisted => "previously failed or rejected (blocklist)".into(),
            Self::FormatNotAllowed { format } => {
                format!("format {} is not in the quality profile", format.as_str())
            }
            Self::NotEnoughSeeders { seeders, minimum } => {
                format!("{seeders} seeders, minimum {minimum}")
            }
            Self::SizeImplausible {
                size_bytes,
                minimum,
            } => {
                format!(
                    "{} MB is too small for the claimed format (expected ≥ {} MB)",
                    size_bytes / 1_000_000,
                    minimum / 1_000_000
                )
            }
            Self::TitleMismatch { similarity } => {
                format!("title only {similarity}% similar to the request")
            }
            Self::UnwantedVariant { word } => format!("looks like a \"{word}\" version"),
            Self::DurationMismatch { difference_ms } => {
                format!("duration differs by {} s", difference_ms / 1000)
            }
            Self::YoutubeNotAllowed => "YouTube is disabled in the quality profile".into(),
        }
    }
}

/// Outcome for one candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluation {
    pub format: Format,
    /// 0–100; meaningful when `rejections` is empty.
    pub score: u32,
    pub rejections: Vec<Rejection>,
}

impl Evaluation {
    pub const fn accepted(&self) -> bool {
        self.rejections.is_empty()
    }
}

const UNWANTED: [&str; 9] = [
    "live",
    "cover",
    "remix",
    "sped up",
    "slowed",
    "8d",
    "karaoke",
    "instrumental",
    "nightcore",
];
const YOUTUBE_DURATION_TOLERANCE_MS: u64 = 5_000;
const ALBUM_DURATION_TOLERANCE: f64 = 0.10;
const MIN_TITLE_SIMILARITY: u32 = 50;

/// Lowercase alphanumeric words, accents and punctuation dropped.
pub fn normalize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && *w != "the" && *w != "a")
        .map(str::to_owned)
        .collect()
}

/// Share (0–100) of the wanted words found in `haystack`.
pub fn similarity(wanted: &str, haystack: &str) -> u32 {
    let wanted = normalize(wanted);
    if wanted.is_empty() {
        return 100;
    }
    let found = normalize(haystack);
    let hits = wanted.iter().filter(|w| found.contains(w)).count();
    u32::try_from(hits * 100 / wanted.len()).unwrap_or(0)
}

/// Evaluate one candidate. `blocklisted` is looked up by the caller.
pub fn evaluate(
    candidate: &Candidate,
    target: &Target,
    profile: &QualityProfile,
    blocklisted: bool,
) -> Evaluation {
    let format = match candidate.source {
        Source::Torrent => Format::detect(&candidate.title),
        Source::Youtube => Format::Opus,
    };
    let mut rejections = Vec::new();
    if blocklisted {
        rejections.push(Rejection::Blocklisted);
    }

    let wanted = format!("{} {}", target.artist, target.title);
    let title_similarity = similarity(
        &wanted,
        &format!(
            "{} {}",
            candidate.title,
            candidate.channel.as_deref().unwrap_or("")
        ),
    );
    if title_similarity < MIN_TITLE_SIMILARITY {
        rejections.push(Rejection::TitleMismatch {
            similarity: title_similarity,
        });
    }

    let candidate_words = normalize(&candidate.title);
    let target_words = normalize(&wanted);
    for word in UNWANTED {
        let parts = normalize(word);
        let in_candidate = parts.iter().all(|p| candidate_words.contains(p));
        let in_target = parts.iter().all(|p| target_words.contains(p));
        if in_candidate && !in_target {
            rejections.push(Rejection::UnwantedVariant {
                word: word.to_owned(),
            });
            break;
        }
    }

    let rank = profile.formats.iter().position(|f| *f == format);
    if rank.is_none() {
        rejections.push(Rejection::FormatNotAllowed { format });
    }

    match candidate.source {
        Source::Torrent => {
            if let Some(seeders) = candidate.seeders
                && seeders < profile.min_seeders
            {
                rejections.push(Rejection::NotEnoughSeeders {
                    seeders,
                    minimum: profile.min_seeders,
                });
            }
            if let (Some(size), Some(duration)) = (candidate.size_bytes, target.duration_ms) {
                let minimum = format.min_bytes_per_second() * duration / 1000;
                if size < minimum {
                    rejections.push(Rejection::SizeImplausible {
                        size_bytes: size,
                        minimum,
                    });
                }
                // A full discography or a box set is far larger than one album.
                let maximum = 400_000 * duration / 1000;
                if size > maximum.max(3_000_000_000) {
                    rejections.push(Rejection::TitleMismatch {
                        similarity: title_similarity.min(MIN_TITLE_SIMILARITY - 1),
                    });
                }
            }
        }
        Source::Youtube => {
            if !profile.allow_youtube {
                rejections.push(Rejection::YoutubeNotAllowed);
            }
            if let (Some(actual), Some(wanted)) = (candidate.duration_ms, target.duration_ms) {
                let difference = actual.abs_diff(wanted);
                if difference > YOUTUBE_DURATION_TOLERANCE_MS {
                    rejections.push(Rejection::DurationMismatch {
                        difference_ms: difference,
                    });
                }
            }
        }
    }

    let score = score(candidate, target, profile, rank, title_similarity);
    Evaluation {
        format,
        score,
        rejections,
    }
}

fn score(
    candidate: &Candidate,
    target: &Target,
    profile: &QualityProfile,
    rank: Option<usize>,
    title_similarity: u32,
) -> u32 {
    // Format: up to 40 points, linear over the profile order.
    let formats = profile.formats.len().max(1);
    let format_points = rank.map_or(0, |r| 40 - u32::try_from(r * 40 / formats).unwrap_or(40));
    // Title match: up to 40 points.
    let title_points = title_similarity * 40 / 100;
    // Source-specific confidence: up to 20 points.
    let confidence = match candidate.source {
        Source::Torrent => {
            let seeders = candidate.seeders.unwrap_or(0).min(20);
            let year = target
                .year
                .as_deref()
                .is_some_and(|y| candidate.title.contains(y));
            seeders / 2 + if year { 10 } else { 0 }
        }
        Source::Youtube => {
            let official = candidate
                .channel
                .as_deref()
                .is_some_and(|c| c.ends_with(" - Topic") || similarity(&target.artist, c) == 100);
            let duration = match (candidate.duration_ms, target.duration_ms) {
                (Some(a), Some(b)) if a.abs_diff(b) <= 2_000 => 5,
                _ => 0,
            };
            (if official { 15 } else { 0 }) + duration
        }
    };
    let _ = ALBUM_DURATION_TOLERANCE;
    (format_points + title_points + confidence).min(100)
}

/// Index of the best accepted candidate, if any.
pub fn best(evaluations: &[Evaluation]) -> Option<usize> {
    evaluations
        .iter()
        .enumerate()
        .filter(|(_, e)| e.accepted())
        .max_by_key(|(_, e)| e.score)
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album() -> Target {
        Target {
            artist: "The Fixtures".into(),
            title: "Test Pressing".into(),
            year: Some("2020".into()),
            duration_ms: Some(620_000),
            track_count: Some(3),
        }
    }

    fn torrent(title: &str, size_mb: u64, seeders: u32) -> Candidate {
        Candidate {
            source: Source::Torrent,
            title: title.into(),
            size_bytes: Some(size_mb * 1_000_000),
            seeders: Some(seeders),
            duration_ms: None,
            channel: None,
        }
    }

    fn youtube(title: &str, channel: &str, seconds: u64) -> Candidate {
        Candidate {
            source: Source::Youtube,
            title: title.into(),
            size_bytes: None,
            seeders: None,
            duration_ms: Some(seconds * 1000),
            channel: Some(channel.into()),
        }
    }

    #[test]
    fn format_names_match_serde() {
        for f in QualityProfile::default().formats {
            assert_eq!(serde_json::to_value(f).unwrap(), f.as_str());
        }
    }

    #[test]
    fn detects_formats() {
        assert_eq!(Format::detect("Album [FLAC 24-96]"), Format::Flac24);
        assert_eq!(Format::detect("Album (2020) FLAC"), Format::Flac);
        assert_eq!(Format::detect("Album [MP3 V0]"), Format::Mp3V0);
        assert_eq!(Format::detect("Album 320kbps"), Format::Mp3_320);
        assert_eq!(Format::detect("Album"), Format::Unknown);
    }

    #[test]
    fn similarity_ignores_case_punctuation_and_articles() {
        assert_eq!(
            similarity(
                "The Fixtures Test Pressing",
                "Fixtures - Test.Pressing (2020)"
            ),
            100
        );
        assert_eq!(
            similarity("The Fixtures Test Pressing", "Other Band - Test"),
            33
        );
    }

    #[test]
    fn flac_beats_mp3_and_both_beat_nothing() {
        let profile = QualityProfile::default();
        let flac = evaluate(
            &torrent("The Fixtures - Test Pressing (2020) [FLAC]", 60, 10),
            &album(),
            &profile,
            false,
        );
        let mp3 = evaluate(
            &torrent("The Fixtures - Test Pressing (2020) [MP3 320]", 25, 30),
            &album(),
            &profile,
            false,
        );
        assert!(flac.accepted() && mp3.accepted(), "{flac:?} {mp3:?}");
        assert!(flac.score > mp3.score);
        assert_eq!(best(&[mp3, flac]), Some(1));
    }

    #[test]
    fn rejects_fakes_wrong_titles_dead_and_blocklisted() {
        let profile = QualityProfile::default();
        let tiny = evaluate(
            &torrent("The Fixtures - Test Pressing [FLAC]", 2, 10),
            &album(),
            &profile,
            false,
        );
        assert!(matches!(
            tiny.rejections[..],
            [Rejection::SizeImplausible { .. }]
        ));
        let other = evaluate(
            &torrent("Someone Else - Greatest Hits [FLAC]", 60, 10),
            &album(),
            &profile,
            false,
        );
        assert!(
            other
                .rejections
                .iter()
                .any(|r| matches!(r, Rejection::TitleMismatch { .. }))
        );
        let dead = evaluate(
            &torrent("The Fixtures - Test Pressing [FLAC]", 60, 0),
            &album(),
            &profile,
            false,
        );
        assert!(
            dead.rejections
                .iter()
                .any(|r| matches!(r, Rejection::NotEnoughSeeders { .. }))
        );
        let blocked = evaluate(
            &torrent("The Fixtures - Test Pressing [FLAC]", 60, 10),
            &album(),
            &profile,
            true,
        );
        assert_eq!(blocked.rejections, vec![Rejection::Blocklisted]);
        let live = evaluate(
            &torrent("The Fixtures - Test Pressing Live [FLAC]", 60, 10),
            &album(),
            &profile,
            false,
        );
        assert!(
            live.rejections
                .iter()
                .any(|r| matches!(r, Rejection::UnwantedVariant { .. }))
        );
    }

    #[test]
    fn youtube_prefers_topic_channel_and_checks_duration() {
        let profile = QualityProfile::default();
        let track = Target {
            artist: "The Fixtures".into(),
            title: "Opening Groove".into(),
            year: None,
            duration_ms: Some(200_000),
            track_count: None,
        };
        let topic = evaluate(
            &youtube("Opening Groove", "The Fixtures - Topic", 200),
            &track,
            &profile,
            false,
        );
        let fan = evaluate(
            &youtube("The Fixtures - Opening Groove (lyrics)", "musicfan99", 201),
            &track,
            &profile,
            false,
        );
        let long = evaluate(
            &youtube("The Fixtures - Opening Groove", "The Fixtures - Topic", 260),
            &track,
            &profile,
            false,
        );
        let remix = evaluate(
            &youtube("The Fixtures - Opening Groove (Remix)", "dj", 200),
            &track,
            &profile,
            false,
        );
        assert!(topic.accepted() && fan.accepted());
        assert!(topic.score > fan.score);
        assert!(topic.score >= profile.auto_grab_threshold, "{topic:?}");
        assert!(matches!(
            long.rejections[..],
            [Rejection::DurationMismatch { .. }]
        ));
        assert!(!remix.accepted());

        let no_youtube = QualityProfile {
            allow_youtube: false,
            ..QualityProfile::default()
        };
        assert!(
            evaluate(
                &youtube("Opening Groove", "The Fixtures - Topic", 200),
                &track,
                &no_youtube,
                false
            )
            .rejections
            .contains(&Rejection::YoutubeNotAllowed)
        );
    }
}
