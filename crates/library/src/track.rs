//! Track references.

use std::path::{Path, PathBuf};

/// Where a track is: an absolute file path and, for a file that holds
/// several pieces, which one (0 for ordinary files). This is the identity of
/// a track everywhere in the player. It carries no metadata.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrackRef {
    pub path: PathBuf,
    pub subsong: u32,
}

impl TrackRef {
    /// The default piece of the file at `path`. A relative path is made
    /// absolute against the working directory, without looking at the disk.
    pub fn file(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        Self {
            path: std::path::absolute(path).unwrap_or_else(|_| path.to_owned()),
            subsong: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // nornheim: SOFT-24/AC1
    #[test]
    fn reference_to_a_relative_path_holds_the_path_under_the_working_directory() {
        let reference = TrackRef::file("album/track.flac");

        assert_eq!(
            reference.path,
            std::env::current_dir().unwrap().join("album/track.flac")
        );
    }

    // nornheim: SOFT-24/AC1
    #[test]
    fn reference_to_a_file_names_its_default_piece() {
        assert_eq!(TrackRef::file("/music/tune.mod").subsong, 0);
    }
}
