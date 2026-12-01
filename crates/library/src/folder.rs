//! Listing one folder, for the file view.

use std::path::{Path, PathBuf};

use crate::sources::{Extensions, entries};

/// What a folder holds that the file view shows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FolderListing {
    /// The folders in it, in natural order.
    pub folders: Vec<PathBuf>,
    /// The files in it that a decoder lists the extension of, in natural
    /// order.
    pub files: Vec<PathBuf>,
}

/// Lists a folder as it is now. Hidden entries are left out.
pub fn list(folder: &Path, extensions: &Extensions) -> Result<FolderListing, String> {
    // Read once here for the reason, when the folder cannot be read.
    std::fs::read_dir(folder).map_err(|error| error.to_string())?;
    let (folders, files) = entries(folder);
    Ok(FolderListing {
        folders,
        files: files
            .into_iter()
            .filter(|file| extensions.lists(file))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn music() -> TempDir {
        let directory = TempDir::new().unwrap();
        for folder in ["Disc 10", "Disc 2", ".trash"] {
            std::fs::create_dir(directory.path().join(folder)).unwrap();
        }
        for file in ["10.flac", "2.flac", "cover.jpg", "Disc 2/inside.flac"] {
            std::fs::write(directory.path().join(file), b"").unwrap();
        }
        directory
    }

    // nornheim: SOFT-24/AC7
    #[test]
    fn listing_holds_the_folders_and_playable_files_directly_inside() {
        let directory = music();

        let listing = list(directory.path(), &Extensions::new(["flac"]));

        let path = |name: &str| directory.path().join(name);
        assert_eq!(
            listing,
            Ok(FolderListing {
                folders: vec![path("Disc 2"), path("Disc 10")],
                files: vec![path("2.flac"), path("10.flac")],
            })
        );
    }

    // nornheim: SOFT-24/AC7
    #[test]
    fn listing_again_shows_a_file_added_since() {
        let directory = music();
        let extensions = Extensions::new(["flac"]);
        list(directory.path(), &extensions).unwrap();
        std::fs::write(directory.path().join("3.flac"), b"").unwrap();

        let listing = list(directory.path(), &extensions).unwrap();

        let names: Vec<_> = listing
            .files
            .iter()
            .map(|file| file.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["2.flac", "3.flac", "10.flac"]);
    }

    // nornheim: SOFT-24/AC7
    #[test]
    fn folder_that_is_not_there_is_reported_with_the_reason() {
        let directory = TempDir::new().unwrap();

        let listing = list(&directory.path().join("gone"), &Extensions::default());

        assert!(
            listing
                .as_ref()
                .is_err_and(|reason| reason.contains("No such file")),
            "the listing was {listing:?}"
        );
    }
}
