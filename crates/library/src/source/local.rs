//! The local source: the files on this machine, in the folders the listener
//! names. A container is a folder and an item is a file in it.
//!
//! This is the only code that turns an id of a source into a file.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use notify::{RecursiveMode, Watcher};

use super::{ContainerId, Cursor, Hint, Hints, ItemKey, Listed, ListedItem, Source, Stamp};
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

/// Why a folder is not watched when the operating system's limit on what a
/// user may watch has been reached.
#[cfg(target_os = "linux")]
pub const LIMIT_REACHED: &str = "the limit on watched folders was reached; it is the system setting \
                                 fs.inotify.max_user_watches";
#[cfg(not(target_os = "linux"))]
pub const LIMIT_REACHED: &str = "the system's limit on watched folders was reached";

/// The music folder a path is in or is.
fn folder_of<'folders>(path: &Path, folders: &'folders [PathBuf]) -> Option<&'folders PathBuf> {
    folders.iter().find(|folder| path.starts_with(folder))
}

/// What a notice from the operating system means for the music folders.
///
/// A notice that something was made, changed or removed is a hint for the
/// music folder it happened in. One that something was opened or read is
/// nothing: the scan's own reading makes those. One that notices were
/// lost is a hint for every folder. An error is a folder that is not
/// watched, or not all of it.
pub fn hints_of(notice: notify::Result<notify::Event>, folders: &[PathBuf]) -> Vec<Hint> {
    let mut hints = Vec::new();
    match notice {
        Ok(event) if event.need_rescan() => {
            hints.extend(
                folders
                    .iter()
                    .map(|folder| Hint::Changed(container(folder))),
            );
        }
        Ok(event) if matches!(event.kind, notify::EventKind::Access(_)) => {}
        Ok(event) => {
            for path in &event.paths {
                if let Some(folder) = folder_of(path, folders) {
                    let hint = Hint::Changed(container(folder));
                    if !hints.contains(&hint) {
                        hints.push(hint);
                    }
                }
            }
        }
        Err(error) => {
            let reason = unwatched_reason(&error);
            // An error that names no path is about all of them.
            let named: Vec<&PathBuf> = error
                .paths
                .iter()
                .filter_map(|path| folder_of(path, folders))
                .collect();
            let unwatched = if named.is_empty() {
                folders.iter().collect()
            } else {
                named
            };
            for folder in unwatched {
                let hint = Hint::Unwatched {
                    root: container(folder),
                    reason: reason.clone(),
                };
                if !hints.contains(&hint) {
                    hints.push(hint);
                }
            }
        }
    }
    hints
}

fn unwatched_reason(error: &notify::Error) -> String {
    match error.kind {
        notify::ErrorKind::MaxFilesWatch => LIMIT_REACHED.to_owned(),
        _ => error.to_string(),
    }
}

/// What is watched, and what watches it.
#[derive(Default)]
struct Watching {
    /// Dropping it ends the watching.
    watcher: Option<notify::RecommendedWatcher>,
    folders: Vec<PathBuf>,
}

/// The files of this machine as a source.
pub struct LocalSource {
    tags: Arc<dyn TagSource>,
    extensions: ExtensionSource,
    watching: Mutex<Watching>,
}

impl LocalSource {
    /// A source whose items are the files with one of the `extensions`,
    /// asked for each time a folder is listed, and whose tags are read
    /// through `tags`.
    pub fn new(tags: Arc<dyn TagSource>, extensions: ExtensionSource) -> Self {
        Self {
            tags,
            extensions,
            watching: Mutex::default(),
        }
    }

    /// The folders that are watched.
    pub fn watched(&self) -> Vec<PathBuf> {
        self.watching
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .folders
            .clone()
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

    /// Watches the folders with everything under them, in the place of
    /// whatever was watched before. A folder that cannot be watched, or
    /// not all of it, is told of as such and is left as far as it got:
    /// what is watched of it still gives hints.
    fn watch(&self, roots: &[ContainerId], hints: Hints) {
        let mut watching = self.watching.lock().unwrap_or_else(PoisonError::into_inner);
        // The old watches go before the new ones are made, so that the two
        // do not count against the system's limit together.
        *watching = Watching::default();
        let folders: Vec<PathBuf> = roots.iter().map(folder).collect();
        if folders.is_empty() {
            return;
        }
        let made = notify::recommended_watcher({
            let folders = folders.clone();
            let hints = Arc::clone(&hints);
            move |notice| {
                for hint in hints_of(notice, &folders) {
                    hints(hint);
                }
            }
        });
        let mut watcher = match made {
            Ok(watcher) => watcher,
            Err(error) => {
                for root in roots {
                    hints(Hint::Unwatched {
                        root: root.clone(),
                        reason: unwatched_reason(&error),
                    });
                }
                return;
            }
        };
        for (root, folder) in roots.iter().zip(&folders) {
            match watcher.watch(folder, RecursiveMode::Recursive) {
                Ok(()) => {
                    watching.folders.push(folder.clone());
                    hints(Hint::Watched(root.clone()));
                }
                Err(error) => hints(Hint::Unwatched {
                    root: root.clone(),
                    reason: unwatched_reason(&error),
                }),
            }
        }
        watching.watcher = Some(watcher);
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
            .map(|item| from_bytes(&item.item).to_string_lossy().into_owned())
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
            .find(|item| item.item == to_bytes(OsStr::new(name)))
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
        // A millisecond is distinct even with Windows SystemTime's 100 ns precision.
        let later = time + std::time::Duration::from_millis(1);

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

    fn folders() -> Vec<PathBuf> {
        vec!["/music".into(), "/mnt/more".into()]
    }

    fn changed(folder: &str) -> Hint {
        Hint::Changed(container(Path::new(folder)))
    }

    fn notice(kind: notify::EventKind, path: &str) -> notify::Result<notify::Event> {
        Ok(notify::Event::new(kind).add_path(path.into()))
    }

    // nornheim: SOFT-84/AC3
    #[test]
    fn notice_of_a_file_made_is_a_hint_for_the_music_folder_it_is_in() {
        let made = notify::EventKind::Create(notify::event::CreateKind::File);

        assert_eq!(
            hints_of(notice(made, "/mnt/more/album/1.flac"), &folders()),
            [changed("/mnt/more")]
        );
    }

    // nornheim: SOFT-84/AC3
    #[test]
    fn notice_of_something_under_no_music_folder_is_no_hint() {
        let made = notify::EventKind::Create(notify::event::CreateKind::File);

        assert_eq!(hints_of(notice(made, "/elsewhere/1.flac"), &folders()), []);
    }

    // nornheim: SOFT-84/AC3
    #[test]
    fn notice_of_a_file_being_read_is_no_hint() {
        let read = notify::EventKind::Access(notify::event::AccessKind::Read);

        assert_eq!(
            hints_of(notice(read, "/music/album/1.flac"), &folders()),
            []
        );
    }

    // nornheim: SOFT-84/AC3
    #[test]
    fn notice_of_a_file_moved_within_a_music_folder_is_one_hint_for_the_folder() {
        let moved = notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Name(
            notify::event::RenameMode::Both,
        )))
        .add_path("/music/a/1.flac".into())
        .add_path("/music/b/1.flac".into());

        assert_eq!(hints_of(Ok(moved), &folders()), [changed("/music")]);
    }

    // nornheim: SOFT-84/AC5
    #[test]
    fn notice_that_notices_were_lost_is_a_hint_for_every_music_folder() {
        let lost =
            notify::Event::new(notify::EventKind::Other).set_flag(notify::event::Flag::Rescan);

        assert_eq!(
            hints_of(Ok(lost), &folders()),
            [changed("/music"), changed("/mnt/more")]
        );
    }

    // nornheim: SOFT-84/AC7
    #[test]
    fn limit_on_watches_reached_under_a_music_folder_is_that_folder_not_watched_naming_the_limit() {
        let limit = notify::Error::new(notify::ErrorKind::MaxFilesWatch)
            .add_path("/music/new album".into());

        assert_eq!(
            hints_of(Err(limit), &folders()),
            [Hint::Unwatched {
                root: container(Path::new("/music")),
                reason: LIMIT_REACHED.to_owned(),
            }]
        );
    }

    // nornheim: SOFT-84/AC7
    #[test]
    fn limit_on_watches_reached_with_no_folder_named_is_every_music_folder_not_watched() {
        let limit = notify::Error::new(notify::ErrorKind::MaxFilesWatch);

        let roots: Vec<ContainerId> = hints_of(Err(limit), &folders())
            .into_iter()
            .filter_map(|hint| match hint {
                Hint::Unwatched { root, .. } => Some(root),
                _ => None,
            })
            .collect();

        assert_eq!(
            roots,
            [
                container(Path::new("/music")),
                container(Path::new("/mnt/more"))
            ]
        );
    }

    /// Collects what a source says of what it watches.
    fn collected() -> (Hints, Arc<Mutex<Vec<Hint>>>) {
        let said = Arc::new(Mutex::new(Vec::new()));
        let hints: Hints = {
            let said = Arc::clone(&said);
            Arc::new(move |hint| said.lock().unwrap().push(hint))
        };
        (hints, said)
    }

    // nornheim: SOFT-84/AC6
    #[test]
    fn folder_that_is_there_is_said_to_be_watched() {
        let directory = music(&["a.flac"]);
        let (hints, said) = collected();
        let root = container(directory.path());

        source().watch(std::slice::from_ref(&root), hints);

        assert_eq!(*said.lock().unwrap(), [Hint::Watched(root)]);
    }

    // nornheim: SOFT-84/AC6
    #[test]
    fn folder_that_is_not_there_is_said_not_to_be_watched() {
        let directory = TempDir::new().unwrap();
        let (hints, said) = collected();
        let root = container(&directory.path().join("gone"));

        source().watch(std::slice::from_ref(&root), hints);

        let said = said.lock().unwrap();
        assert!(
            matches!(&said[..], [Hint::Unwatched { root: unwatched, .. }] if *unwatched == root),
            "{said:?}"
        );
    }

    // nornheim: SOFT-84/AC9
    #[test]
    fn folders_watched_are_the_ones_given_last() {
        let first = music(&["a.flac"]);
        let second = music(&["b.flac"]);
        let source = source();
        let (hints, _) = collected();
        source.watch(
            &[container(first.path()), container(second.path())],
            Arc::clone(&hints),
        );

        source.watch(&[container(second.path())], hints);

        assert_eq!(source.watched(), [second.path().to_owned()]);
    }

    // nornheim: SOFT-84/AC9
    #[test]
    fn nothing_is_watched_when_no_folders_are_given() {
        let directory = music(&["a.flac"]);
        let source = source();
        let (hints, _) = collected();
        source.watch(&[container(directory.path())], Arc::clone(&hints));

        source.watch(&[], hints);

        assert_eq!(source.watched(), Vec::<PathBuf>::new());
    }

    // nornheim: SOFT-84/AC3
    #[test]
    fn file_made_in_a_watched_folder_is_told_of_as_a_change_to_the_folder() {
        let directory = music(&["album/a.flac"]);
        let root = container(directory.path());
        let (sender, changes) = std::sync::mpsc::channel();
        let sender = Mutex::new(sender);
        let hints: Hints = Arc::new(move |hint| {
            if matches!(hint, Hint::Changed(_)) {
                let _ = sender.lock().unwrap().send(hint);
            }
        });
        let source = source();
        source.watch(std::slice::from_ref(&root), hints);

        std::fs::write(directory.path().join("album/b.flac"), b"audio").unwrap();

        assert_eq!(
            changes.recv_timeout(std::time::Duration::from_secs(10)),
            Ok(Hint::Changed(root))
        );
    }
}
