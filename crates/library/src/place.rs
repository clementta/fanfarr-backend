//! Put a file at its library path: hardlink, copy or move, never overwriting (ADR 0006, 0019).

use std::io::ErrorKind;
use std::path::Path;

use crate::LibraryError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Keep the source (torrents keep seeding); falls back to copy across filesystems.
    Hardlink,
    /// Keep the source, independent copy (needed when tags will be rewritten).
    Copy,
    /// Source goes away (yt-dlp downloads); copy + delete across filesystems.
    Move,
}

/// What actually happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placed {
    Hardlinked,
    Copied,
    Moved,
}

/// Place `src` at `dst`, creating parent folders. Fails if `dst` exists.
///
/// # Errors
///
/// [`LibraryError::Exists`] when the target is taken, or IO errors.
pub fn place(src: &Path, dst: &Path, mode: Mode) -> Result<Placed, LibraryError> {
    if dst.exists() {
        return Err(LibraryError::Exists(dst.display().to_string()));
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match mode {
        Mode::Hardlink => match std::fs::hard_link(src, dst) {
            Ok(()) => Ok(Placed::Hardlinked),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                Err(LibraryError::Exists(dst.display().to_string()))
            }
            Err(_) => copy_new(src, dst).map(|()| Placed::Copied),
        },
        Mode::Copy => copy_new(src, dst).map(|()| Placed::Copied),
        Mode::Move => {
            // `rename` overwrites silently, so the existence check above is the guard; the
            // window between check and rename is acceptable for a single-writer importer.
            if std::fs::rename(src, dst).is_err() {
                copy_new(src, dst)?;
                std::fs::remove_file(src)?;
            }
            Ok(Placed::Moved)
        }
    }
}

/// Copy into a file that must not exist yet (`create_new`), so nothing is ever overwritten.
fn copy_new(src: &Path, dst: &Path) -> Result<(), LibraryError> {
    let mut from = std::fs::File::open(src)?;
    let mut to = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
        .map_err(|e| {
            if e.kind() == ErrorKind::AlreadyExists {
                LibraryError::Exists(dst.display().to_string())
            } else {
                e.into()
            }
        })?;
    std::io::copy(&mut from, &mut to)?;
    to.sync_all()?;
    Ok(())
}

/// Whether two paths are on the same filesystem (hardlinks possible).
#[cfg(unix)]
pub fn same_filesystem(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(a)?.dev() == std::fs::metadata(b)?.dev())
}

#[cfg(not(unix))]
pub fn same_filesystem(_a: &Path, _b: &Path) -> std::io::Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.flac");
        std::fs::write(&src, b"audio").unwrap();

        let linked = dir.path().join("lib/a/linked.flac");
        assert_eq!(
            place(&src, &linked, Mode::Hardlink).unwrap(),
            Placed::Hardlinked
        );
        assert!(src.exists());
        assert!(matches!(
            place(&src, &linked, Mode::Copy),
            Err(LibraryError::Exists(_))
        ));

        let copied = dir.path().join("lib/b/copied.flac");
        assert_eq!(place(&src, &copied, Mode::Copy).unwrap(), Placed::Copied);
        std::fs::write(&copied, b"changed").unwrap();
        assert_eq!(
            std::fs::read(&src).unwrap(),
            b"audio",
            "copies are independent"
        );

        let moved = dir.path().join("lib/c/moved.flac");
        assert_eq!(place(&src, &moved, Mode::Move).unwrap(), Placed::Moved);
        assert!(!src.exists() && moved.exists());
        assert!(same_filesystem(dir.path(), &moved).unwrap());
    }
}
