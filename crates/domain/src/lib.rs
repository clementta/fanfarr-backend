//! Pure domain types and rules: identifiers, state machines, scoring, matching and naming.
//!
//! This crate performs no IO and depends on no runtime, so everything in it is unit-testable.

mod mbid;
mod track_status;

pub use mbid::{Mbid, MbidError};
pub use track_status::{TrackStatus, UnknownTrackStatus};
