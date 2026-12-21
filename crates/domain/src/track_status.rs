use std::fmt;
use std::str::FromStr;

/// Lifecycle of one requested track (see `docs/domain.md` in the meta repo).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrackStatus {
    Wanted,
    NeedsReview,
    Queued,
    Downloading,
    Paused,
    Importing,
    Imported,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown track status: {0:?}")]
pub struct UnknownTrackStatus(String);

impl TrackStatus {
    pub const ALL: [Self; 8] = [
        Self::Wanted,
        Self::NeedsReview,
        Self::Queued,
        Self::Downloading,
        Self::Paused,
        Self::Importing,
        Self::Imported,
        Self::Failed,
    ];

    /// Stable database / API representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wanted => "wanted",
            Self::NeedsReview => "needs_review",
            Self::Queued => "queued",
            Self::Downloading => "downloading",
            Self::Paused => "paused",
            Self::Importing => "importing",
            Self::Imported => "imported",
            Self::Failed => "failed",
        }
    }

    /// Whether the state machine allows moving from `self` to `next`.
    pub const fn can_transition_to(self, next: Self) -> bool {
        use TrackStatus::{
            Downloading, Failed, Imported, Importing, NeedsReview, Paused, Queued, Wanted,
        };
        match self {
            Wanted => matches!(next, Queued | NeedsReview),
            NeedsReview => matches!(next, Queued),
            Queued => matches!(next, Downloading | Failed),
            Downloading => matches!(next, Paused | Importing | Failed),
            Paused => matches!(next, Downloading | Failed),
            Importing => matches!(next, Imported | NeedsReview | Failed),
            Failed => matches!(next, Wanted),
            Imported => false,
        }
    }
}

impl FromStr for TrackStatus {
    type Err = UnknownTrackStatus;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == s)
            .ok_or_else(|| UnknownTrackStatus(s.to_owned()))
    }
}

impl fmt::Display for TrackStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::TrackStatus::*;
    use super::*;

    #[test]
    fn string_round_trip() {
        for status in TrackStatus::ALL {
            assert_eq!(status.as_str().parse::<TrackStatus>().unwrap(), status);
        }
        assert!("bogus".parse::<TrackStatus>().is_err());
    }

    #[test]
    fn happy_path_is_allowed() {
        let path = [
            Wanted,
            Queued,
            Downloading,
            Paused,
            Downloading,
            Importing,
            Imported,
        ];
        for pair in path.windows(2) {
            assert!(
                pair[0].can_transition_to(pair[1]),
                "{} -> {}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn imported_is_terminal_and_skips_are_rejected() {
        assert!(
            TrackStatus::ALL
                .iter()
                .all(|s| !Imported.can_transition_to(*s))
        );
        assert!(!Wanted.can_transition_to(Imported));
        assert!(!Queued.can_transition_to(Importing));
    }
}
