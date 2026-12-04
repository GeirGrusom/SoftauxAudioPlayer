//! The local source: the files on this machine, in the folders the listener
//! names. A container is a folder and an item is a file in it.
//!
//! This is the only code that turns an id of a source into a file.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use super::{ContainerId, Cursor, ItemKey, Listed, ListedItem, Source, Stamp};
use crate::service::ExtensionSource;
use crate::sources::is_hidden;
use crate::tags::{RawMetadata, TagSource};
use crate::track::TrackRef;

/// What the local source is called in the database.
pub const NAME: &str = "local";

/// A name as bytes.
#[cfg(unix)]
fn to_bytes(name: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    name.as_bytes().to_vec()
}

/// The name the bytes were made from.
#[cfg(unix)]
fn from_bytes(bytes: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(bytes.to_vec())
}

/// A name as bytes: its 16-bit units, the low byte of each first.
#[cfg(windows)]
fn to_bytes(name: &OsStr) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    name.encode_wide().flat_map(u16::to_le_bytes).collect()
}

/// The name the bytes were made from.
#[cfg(windows)]
fn from_bytes(bytes: &[u8]) -> OsString {
    use std::os::windows::ffi::OsStringExt;
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    OsString::from_wide(&units)
}

/// A name as bytes, where the platform has no form of its own for one: as
/// text, with what is not Unicode replaced.
#[cfg(not(any(unix, windows)))]
fn to_bytes(name: &OsStr) -> Vec<u8> {
    name.to_string_lossy().into_owned().into_bytes()
}

/// The name the bytes were made from.
#[cfg(not(any(unix, windows)))]
fn from_bytes(bytes: &[u8]) -> OsString {
    String::from_utf8_lossy(bytes).into_owned().into()
}

/// The container a folder is.
pub fn container(folder: &Path) -> ContainerId {
    ContainerId(to_bytes(folder.as_os_str()))
}

/// The folder a container of the local source is.
pub fn folder(container: &ContainerId) -> PathBuf {
    from_bytes(&container.0).into()
}

/// The item a file is: its name, in the folder it is in. A file's name is
/// kept as the operating system gives it and not as text, since it need
/// not be valid Unicode.
pub fn item(file: &Path) -> ItemKey {
    ItemKey {
        source: NAME.to_owned(),
        container: container(file.parent().unwrap_or(Path::new(""))),
        item: to_bytes(file.file_name().unwrap_or_default()),
    }
}

/// The file an item of the local source is.
pub fn file(item: &ItemKey) -> PathBuf {
    folder(&item.container).join(from_bytes(&item.item))
}

/// The stamp of a file with this size and modification time: the two as
/// bytes, the time in nanoseconds since 1970 where the file system gives
/// one.
pub fn stamp(size: u64, modified: Option<SystemTime>) -> Stamp {
    let mut bytes = size.to_le_bytes().to_vec();
    if let Some(modified) = modified {
        let nanoseconds = match modified.duration_since(UNIX_EPOCH) {
            Ok(after) => i128::try_from(after.as_nanos()).unwrap_or(i128::MAX),
            Err(before) => -i128::try_from(before.duration().as_nanos()).unwrap_or(i128::MAX),
        };
        bytes.extend_from_slice(&nanoseconds.to_le_bytes());
    }
    Stamp(bytes)
}

/// The stamp of the file that is at `path` now.
pub fn stamp_of(path: &Path) -> std::io::Result<Stamp> {
    let metadata = std::fs::metadata(path)?;
    Ok(stamp(metadata.len(), metadata.modified().ok()))
}

/// The files of this machine as a source.
pub struct LocalSource {
    tags: Arc<dyn TagSource>,
    extensions: ExtensionSource,
}

impl LocalSource {
    /// A source whose items are the files with one of the `extensions`,
    /// asked for each time a folder is listed, and whose tags are read
    /// through `tags`.
    pub fn new(tags: Arc<dyn TagSource>, extensions: ExtensionSource) -> Self {
        Self { tags, extensions }
    }
}

impl Source for LocalSource {
    fn name(&self) -> &str {
        NAME
    }

    /// A folder's playable files and its sub-folders, hidden ones passed
    /// over, in one page. A link to a folder is given as the folder it
    /// leads to, so that a link back to a folder above gives a container
    /// that has been listed already and not an endless one.
    fn list(&self, container: &ContainerId, _from: Option<&Cursor>) -> Result<Listed, String> {
        let folder = folder(container);
        let extensions = (self.extensions)();
        let mut listed = Listed::default();
        for entry in std::fs::read_dir(&folder).map_err(|error| error.to_string())? {
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            if is_hidden(&name) {
                continue;
            }
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            // What a link leads to, when it leads anywhere.
            let Ok(metadata) = (if kind.is_symlink() {
                std::fs::metadata(&path)
            } else {
                entry.metadata()
            }) else {
                continue;
            };
            if metadata.is_dir() {
                let folder = if kind.is_symlink() {
                    match path.canonicalize() {
                        Ok(real) => real,
                        Err(_) => continue,
                    }
                } else {
                    path
                };
                listed.containers.push(self::container(&folder));
            } else if metadata.is_file() && extensions.lists(&path) {
                listed.items.push(ListedItem {
                    item: to_bytes(&name),
                    stamp: stamp(metadata.len(), metadata.modified().ok()),
                });
            }
        }
        Ok(listed)
    }

    fn describe(&self, item: &ItemKey, subsong: u32) -> Result<RawMetadata, String> {
        self.tags.metadata(&TrackRef {
            path: file(item),
            subsong,
        })
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::sources::Extensions;
    use crate::tags::RawPicture;

    /// A source of tags that gives each file its name as title.
    struct NameAsTitle;

    impl TagSource for NameAsTitle {
        fn metadata(&self, track: &TrackRef) -> Result<RawMetadata, String> {
            let name = track.path.file_stem().unwrap().to_string_lossy();
            Ok(RawMetadata {
                tags: vec![
                    ("title".into(), name.into_owned()),
                    ("x-piece".into(), track.subsong.to_string()),
                ],
                ..RawMetadata::default()
            })
        }

        fn pictures(&self, _track: &TrackRef) -> Result<Vec<RawPicture>, String> {
            Ok(Vec::new())
        }
    }

    fn source() -> LocalSource {
        LocalSource::new(
            Arc::new(NameAsTitle),
            Arc::new(|| Extensions::new(["flac"])),
        )
    }

    fn music(files: &[&str]) -> TempDir {
        let directory = TempDir::new().unwrap();
        for file in files {
            let path = directory.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"audio").unwrap();
        }
        directory
    }

    /// The names of the items a folder lists, in order of name.
    fn items(source: &LocalSource, folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = source
            .list(&container(folder), None)
            .unwrap()
            .items
            .into_iter()
            .map(|item| String::from_utf8(item.item).unwrap())
            .collect();
        names.sort();
        names
    }

    fn containers(source: &LocalSource, folder: &Path) -> Vec<PathBuf> {
        let mut folders: Vec<PathBuf> = source
            .list(&container(folder), None)
            .unwrap()
            .containers
            .iter()
            .map(self::folder)
            .collect();
        folders.sort();
        folders
    }

    fn stamp_listed(source: &LocalSource, folder: &Path, name: &str) -> Stamp {
        source
            .list(&container(folder), None)
            .unwrap()
            .items
            .into_iter()
            .find(|item| item.item == name.as_bytes())
            .unwrap()
            .stamp
    }

    // nornheim: SOFT-90/AC1
    #[test]
    fn folder_lists_its_files_with_a_listed_extension_by_name() {
        let directory = music(&["2.flac", "1.flac", "cover.jpg", "notes.txt"]);

        assert_eq!(items(&source(), directory.path()), ["1.flac", "2.flac"]);
    }

    // nornheim: SOFT-90/AC1
    #[test]
    fn folder_lists_the_folders_in_it_as_containers_and_not_what_is_in_them() {
        let directory = music(&["a.flac", "live/b.flac", "live/1999/c.flac"]);
        let source = source();

        assert_eq!(
            (
                items(&source, directory.path()),
                containers(&source, directory.path())
            ),
            (
                vec!["a.flac".to_owned()],
                vec![directory.path().join("live")]
            )
        );
    }

    // nornheim: SOFT-90/AC1
    #[test]
    fn hidden_files_and_folders_are_left_out_of_a_list() {
        let directory = music(&["a.flac", ".b.flac", ".trash/c.flac"]);
        let source = source();

        assert_eq!(
            (
                items(&source, directory.path()),
                containers(&source, directory.path())
            ),
            (vec!["a.flac".to_owned()], Vec::new())
        );
    }

    // nornheim: SOFT-90/AC1
    #[cfg(unix)]
    #[test]
    fn link_to_a_folder_is_listed_as_the_folder_it_leads_to() {
        let directory = music(&["album/a.flac"]);
        let real = directory.path().canonicalize().unwrap();
        std::os::unix::fs::symlink(&real, real.join("album/back")).unwrap();

        assert_eq!(containers(&source(), &real.join("album")), [real]);
    }

    // nornheim: SOFT-90/AC1
    #[cfg(unix)]
    #[test]
    fn file_whose_name_is_not_unicode_is_listed_under_the_name_it_has() {
        use std::os::unix::ffi::OsStrExt;
        let directory = TempDir::new().unwrap();
        let name = OsStr::from_bytes(b"caf\xe9.flac");
        std::fs::write(directory.path().join(name), b"audio").unwrap();

        let listed = source().list(&container(directory.path()), None).unwrap();

        assert_eq!(listed.items[0].item, b"caf\xe9.flac");
    }

    // nornheim: SOFT-90/AC2
    #[test]
    fn file_listed_twice_unchanged_has_the_same_stamp() {
        let directory = music(&["a.flac"]);
        let source = source();
        let first = stamp_listed(&source, directory.path(), "a.flac");

        let second = stamp_listed(&source, directory.path(), "a.flac");

        assert_eq!(second, first);
    }

    // nornheim: SOFT-90/AC2
    #[test]
    fn stamps_of_two_sizes_at_the_same_time_differ() {
        let time = Some(UNIX_EPOCH + std::time::Duration::from_secs(1_764_547_200));

        assert_ne!(stamp(5, time), stamp(6, time));
    }

    // nornheim: SOFT-90/AC2
    #[test]
    fn stamps_of_the_same_size_at_two_times_differ() {
        let time = UNIX_EPOCH + std::time::Duration::from_secs(1_764_547_200);
        let later = time + std::time::Duration::from_nanos(1);

        assert_ne!(stamp(5, Some(time)), stamp(5, Some(later)));
    }

    // nornheim: SOFT-90/AC2
    #[test]
    fn stamp_a_file_is_listed_with_is_the_stamp_of_the_file() {
        let directory = music(&["a.flac"]);

        let listed = stamp_listed(&source(), directory.path(), "a.flac");

        assert_eq!(listed, stamp_of(&directory.path().join("a.flac")).unwrap());
    }

    // nornheim: SOFT-90/AC3
    #[test]
    fn folder_that_is_not_there_is_answered_with_the_reason_it_could_not_be_read() {
        let directory = TempDir::new().unwrap();
        let gone = directory.path().join("gone");
        let reason = std::fs::read_dir(&gone).unwrap_err().to_string();

        let listed = source().list(&container(&gone), None);

        assert_eq!(listed, Err(reason));
    }

    // nornheim: SOFT-90/AC3
    #[test]
    fn folder_with_nothing_in_it_is_answered_with_an_empty_list() {
        let directory = TempDir::new().unwrap();

        let listed = source().list(&container(directory.path()), None);

        assert_eq!(listed, Ok(Listed::default()));
    }

    // nornheim: SOFT-90/AC4
    #[test]
    fn item_is_described_with_the_tags_of_its_file() {
        let described = source().describe(&item(Path::new("/music/album/Hunter.flac")), 0);

        assert_eq!(
            described.map(|raw| raw.tags[0].clone()),
            Ok(("title".to_owned(), "Hunter".to_owned()))
        );
    }

    // nornheim: SOFT-90/AC4
    #[test]
    fn piece_of_an_item_is_described_as_that_piece() {
        let described = source().describe(&item(Path::new("/music/tune.mod")), 3);

        assert_eq!(
            described.map(|raw| raw.tags[1].clone()),
            Ok(("x-piece".to_owned(), "3".to_owned()))
        );
    }

    // nornheim: SOFT-90/AC6
    #[test]
    fn item_of_a_file_is_its_name_in_its_folder() {
        let key = item(Path::new("/music/Homogenic/01 Hunter.flac"));

        assert_eq!(
            (file(&key), folder(&key.container)),
            (
                PathBuf::from("/music/Homogenic/01 Hunter.flac"),
                PathBuf::from("/music/Homogenic")
            )
        );
    }
}
