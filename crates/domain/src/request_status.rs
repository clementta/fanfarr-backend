use std::fmt;
use std::str::FromStr;

use crate::TrackStatus;

/// Aggregate status of a request, derived from its tracks once the edition is resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RequestStatus {
    /// Waiting for MusicBrainz edition/tracklist resolution.
    Resolving,
    Wanted,
    Searching,
    NeedsReview,
    Downloading,
    Importing,
    /// Some tracks imported, the rest not active.
    Partial,
    Imported,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown request status: {0:?}")]
pub struct UnknownRequestStatus(String);

impl RequestStatus {
    pub const ALL: [Self; 9] = [
        Self::Resolving,
        Self::Wanted,
        Self::Searching,
        Self::NeedsReview,
        Self::Downloading,
        Self::Importing,
        Self::Partial,
        Self::Imported,
        Self::Failed,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Resolving => "resolving",
            Self::Wanted => "wanted",
            Self::Searching => "searching",
            Self::NeedsReview => "needs_review",
            Self::Downloading => "downloading",
            Self::Importing => "importing",
            Self::Partial => "partial",
            Self::Imported => "imported",
            Self::Failed => "failed",
        }
    }

    /// Derive the request status from its tracks: everything imported → `Imported`; any active
    /// work wins over idle states; some imported and nothing active → `Partial`.
    pub fn from_tracks(tracks: &[TrackStatus]) -> Self {
        use TrackStatus as T;
        if tracks.is_empty() {
            return Self::Resolving;
        }
        let any = |wanted: &[T]| tracks.iter().any(|s| wanted.contains(s));
        if tracks.iter().all(|s| *s == T::Imported) {
            Self::Imported
        } else if any(&[T::Importing]) {
            Self::Importing
        } else if any(&[T::Downloading, T::Queued, T::Paused]) {
            Self::Downloading
        } else if any(&[T::NeedsReview]) {
            Self::NeedsReview
        } else if any(&[T::Imported]) {
            Self::Partial
        } else if tracks.iter().all(|s| *s == T::Failed) {
            Self::Failed
        } else {
            Self::Wanted
        }
    }
}

impl FromStr for RequestStatus {
    type Err = UnknownRequestStatus;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == s)
            .ok_or_else(|| UnknownRequestStatus(s.to_owned()))
    }
}

impl fmt::Display for RequestStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TrackStatus as T;

    #[test]
    fn derives_status_from_tracks() {
        let cases: [(&[T], RequestStatus); 7] = [
            (&[], RequestStatus::Resolving),
            (&[T::Imported, T::Imported], RequestStatus::Imported),
            (&[T::Imported, T::Wanted], RequestStatus::Partial),
            (&[T::Imported, T::Downloading], RequestStatus::Downloading),
            (&[T::Wanted, T::NeedsReview], RequestStatus::NeedsReview),
            (&[T::Failed, T::Failed], RequestStatus::Failed),
            (&[T::Failed, T::Wanted], RequestStatus::Wanted),
        ];
        for (tracks, expected) in cases {
            assert_eq!(RequestStatus::from_tracks(tracks), expected, "{tracks:?}");
        }
    }

    #[test]
    fn string_round_trip() {
        for status in RequestStatus::ALL {
            assert_eq!(status.as_str().parse::<RequestStatus>().unwrap(), status);
        }
    }
}
