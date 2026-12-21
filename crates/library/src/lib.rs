//! Library IO (ADR 0006): read audio facts, write tags and cover art, place files in the
//! library without ever overwriting, and AcoustID fingerprint lookups.
//!
//! Everything here is blocking filesystem work; async callers wrap it in `spawn_blocking`.

pub mod acoustid;
mod error;
pub mod place;
pub mod tags;

use std::path::{Path, PathBuf};

pub use error::LibraryError;

/// Extensions fanfarr imports and scans.
pub const AUDIO_EXTENSIONS: [&str; 10] = [
    "flac", "mp3", "m4a", "opus", "ogg", "oga", "wav", "aiff", "wv", "ape",
];

pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| AUDIO_EXTENSIONS.iter().any(|a| a.eq_ignore_ascii_case(e)))
}

/// All audio files under `root` (or `root` itself if it is one), sorted, symlinks not followed.
///
/// # Errors
///
/// Unreadable directories.
pub fn audio_files(root: &Path) -> Result<Vec<PathBuf>, LibraryError> {
    let mut out = Vec::new();
    if root.is_file() {
        if is_audio(root) {
            out.push(root.to_path_buf());
        }
        return Ok(out);
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() && is_audio(&path) {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}
