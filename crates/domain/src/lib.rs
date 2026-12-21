//! Pure domain types and rules: identifiers, state machines, scoring, matching and naming.
//!
//! This crate performs no IO and depends on no runtime, so everything in it is unit-testable.

mod edition;
pub mod matching;
mod mbid;
pub mod naming;
mod request_status;
pub mod scoring;
mod track_status;

pub use edition::{EditionPreferences, ReleaseSummary, pick_edition};
pub use mbid::{Mbid, MbidError};
pub use request_status::{RequestStatus, UnknownRequestStatus};
pub use track_status::{TrackStatus, UnknownTrackStatus};
