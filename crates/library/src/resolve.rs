//! Telling playback where a track is and whether it is still there.

use std::fs::File;
use std::io::ErrorKind;

use crate::track::TrackRef;

/// Why a track cannot be played.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unplayable {
    #[error("the file is missing")]
    Missing,
    #[error("it is not a file")]
    NotAFile,
    #[error("the file may not be read")]
    NoPermission,
    #[error("the file cannot be read: {0}")]
    Unreadable(String),
}

/// Confirms that a track's file is there and can be read. The file is
/// opened to find out and closed again: the engine opens it for itself.
pub fn resolve(track: &TrackRef) -> Result<TrackRef, Unplayable> {
    let unplayable = |error: std::io::Error| match error.kind() {
        ErrorKind::NotFound => Unplayable::Missing,
        ErrorKind::PermissionDenied => Unplayable::NoPermission,
        _ => Unplayable::Unreadable(error.to_string()),
    };
    let metadata = std::fs::metadata(&track.path).map_err(unplayable)?;
    if !metadata.is_file() {
        return Err(Unplayable::NotAFile);
    }
    File::open(&track.path).map_err(unplayable)?;
    Ok(track.clone())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    // nornheim: SOFT-24/AC6
    #[test]
    fn track_whose_file_is_there_resolves_to_itself() {
        let directory = TempDir::new().unwrap();
        let track = TrackRef {
            path: directory.path().join("tune.mod"),
            subsong: 3,
        };
        std::fs::write(&track.path, b"").unwrap();

        assert_eq!(resolve(&track), Ok(track));
    }

    // nornheim: SOFT-24/AC6
    #[test]
    fn track_whose_file_is_gone_is_unplayable_as_missing() {
        let directory = TempDir::new().unwrap();

        let resolved = resolve(&TrackRef::file(directory.path().join("gone.flac")));

        assert_eq!(resolved, Err(Unplayable::Missing));
    }

    // nornheim: SOFT-24/AC6
    #[test]
    fn track_that_is_a_folder_is_unplayable_as_not_a_file() {
        let directory = TempDir::new().unwrap();

        let resolved = resolve(&TrackRef::file(directory.path()));

        assert_eq!(resolved, Err(Unplayable::NotAFile));
    }

    // nornheim: SOFT-24/AC6
    #[cfg(unix)]
    #[test]
    fn track_whose_file_may_not_be_read_is_unplayable_for_lack_of_permission() {
        use std::os::unix::fs::PermissionsExt;
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("locked.flac");
        std::fs::write(&path, b"").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();

        let resolved = resolve(&TrackRef::file(&path));

        assert_eq!(resolved, Err(Unplayable::NoPermission));
    }

    // nornheim: SOFT-24/AC6, SOFT-24/AC8
    #[cfg(unix)]
    #[test]
    fn track_whose_file_name_is_not_unicode_resolves_to_itself() {
        use std::os::unix::ffi::OsStringExt;
        let directory = TempDir::new().unwrap();
        let track = TrackRef::file(
            directory
                .path()
                .join(std::ffi::OsString::from_vec(b"caf\xe9.flac".to_vec())),
        );
        std::fs::write(&track.path, b"").unwrap();

        assert_eq!(resolve(&track), Ok(track));
    }
}
