//! Turning what the listener opens into track references.
//!
//! Only directory entries are read. No file is opened, so a large folder
//! lists quickly, and tracks are handed over in batches while the walk goes
//! on.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::natural::compare_names;
use crate::playlist::{self, Playlist};
use crate::track::TrackRef;

/// How many tracks are handed over at a time.
pub const BATCH: usize = 64;

/// The file name extensions folders are searched for: those the enabled
/// decoders list, in lower case, without the dot.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Extensions(HashSet<String>);

impl Extensions {
    pub fn new(extensions: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        Self(
            extensions
                .into_iter()
                .map(|extension| extension.as_ref().to_lowercase())
                .collect(),
        )
    }

    /// Whether a file's extension is one of these, without regard to case.
    pub fn lists(&self, file: &Path) -> bool {
        file.extension()
            .and_then(OsStr::to_str)
            .is_some_and(|extension| self.0.contains(&extension.to_lowercase()))
    }
}

/// Hidden files and folders are passed over.
pub fn is_hidden(name: &OsStr) -> bool {
    name.as_encoded_bytes().first() == Some(&b'.')
}

/// What a folder holds, each kind in natural order: its sub-folders, and
/// its files. Hidden entries are left out. A folder that cannot be read
/// holds nothing.
pub(crate) fn entries(folder: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut folders = Vec::new();
    let mut files = Vec::new();
    let Ok(listing) = std::fs::read_dir(folder) else {
        return (folders, files);
    };
    for entry in listing.flatten() {
        if is_hidden(&entry.file_name()) {
            continue;
        }
        let path = entry.path();
        // The entry says what it is without a look at the file, except for
        // a link, which is followed.
        let is_folder = match entry.file_type() {
            Ok(kind) if kind.is_symlink() => path.is_dir(),
            Ok(kind) => kind.is_dir(),
            Err(_) => continue,
        };
        if is_folder {
            folders.push(path);
        } else {
            files.push(path);
        }
    }
    let by_name = |a: &PathBuf, b: &PathBuf| {
        compare_names(
            a.file_name().unwrap_or_default(),
            b.file_name().unwrap_or_default(),
        )
    };
    folders.sort_by(by_name);
    files.sort_by(by_name);
    (folders, files)
}

struct Walk<'a, F: FnMut(Vec<TrackRef>)> {
    extensions: &'a Extensions,
    cancelled: &'a AtomicBool,
    batch: Vec<TrackRef>,
    emit: F,
    /// The folders being walked, from the source down to the current one,
    /// as the disk names them: a link back to one of them is a loop.
    above: Vec<PathBuf>,
}

impl<F: FnMut(Vec<TrackRef>)> Walk<'_, F> {
    fn add(&mut self, path: PathBuf) {
        self.batch.push(TrackRef { path, subsong: 0 });
        if self.batch.len() >= BATCH {
            (self.emit)(std::mem::take(&mut self.batch));
        }
    }

    /// Adds a folder's tracks in path order: every entry in the order of
    /// its name, a sub-folder with everything in it at its place.
    fn folder(&mut self, folder: &Path) {
        if self.cancelled.load(Relaxed) {
            return;
        }
        let Ok(real) = folder.canonicalize() else {
            return;
        };
        if self.above.contains(&real) {
            return;
        }
        self.above.push(real);
        let (folders, files) = entries(folder);
        // Merged, so that "2 - live" (a folder) comes between "1.flac" and
        // "10.flac".
        let mut merged: Vec<(PathBuf, bool)> = folders
            .into_iter()
            .map(|path| (path, true))
            .chain(files.into_iter().map(|path| (path, false)))
            .collect();
        merged.sort_by(|(a, _), (b, _)| {
            compare_names(
                a.file_name().unwrap_or_default(),
                b.file_name().unwrap_or_default(),
            )
        });
        for (path, is_folder) in merged {
            if is_folder {
                self.folder(&path);
            } else if self.extensions.lists(&path) {
                self.add(path);
            }
        }
        self.above.pop();
    }
}

/// Finds the tracks in files, folders and playlists, in play order, and
/// hands them to `emit` in batches. A playlist file given by name gives the
/// tracks it lists; one found inside a folder is passed over like any file
/// that is not audio. A folder is searched, with the folders in it, for
/// files with one of the `extensions`. A file given by name is taken as it
/// is, whatever its extension, and whether or not it is there: playing it
/// says what is wrong with it. Stops early once `cancelled` is set.
pub fn expand(
    sources: &[PathBuf],
    extensions: &Extensions,
    cancelled: &AtomicBool,
    emit: impl FnMut(Vec<TrackRef>),
) {
    let mut walk = Walk {
        extensions,
        cancelled,
        batch: Vec::new(),
        emit,
        above: Vec::new(),
    };
    for source in sources {
        if cancelled.load(Relaxed) {
            break;
        }
        let source = std::path::absolute(source).unwrap_or_else(|_| source.clone());
        if source.is_dir() {
            walk.folder(&source);
        } else if playlist::is_playlist(&source) {
            // A playlist gives its tracks in its own order. One that
            // cannot be read gives none.
            for track in playlist::load(&source).iter().flat_map(Playlist::tracks) {
                walk.batch.push(track.clone());
                if walk.batch.len() >= BATCH {
                    (walk.emit)(std::mem::take(&mut walk.batch));
                }
            }
        } else {
            walk.add(source);
        }
    }
    if !walk.batch.is_empty() && !cancelled.load(Relaxed) {
        (walk.emit)(std::mem::take(&mut walk.batch));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use tempfile::TempDir;

    use super::*;

    fn audio() -> Extensions {
        Extensions::new(["flac", "mp3"])
    }

    /// A folder holding the files named, all empty.
    fn folder(files: &[&str]) -> TempDir {
        let directory = TempDir::new().unwrap();
        for file in files {
            let path = directory.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"").unwrap();
        }
        directory
    }

    /// The tracks found, as paths under the folder.
    fn found(directory: &TempDir, sources: &[&str]) -> Vec<String> {
        let sources: Vec<PathBuf> = sources
            .iter()
            .map(|source| directory.path().join(source))
            .collect();
        let mut tracks = Vec::new();
        expand(&sources, &audio(), &AtomicBool::new(false), |batch| {
            tracks.extend(batch);
        });
        tracks
            .iter()
            .map(|track| {
                track
                    .path
                    .strip_prefix(directory.path())
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
                    .replace(std::path::MAIN_SEPARATOR, "/")
            })
            .collect()
    }

    // nornheim: SOFT-24/AC2
    #[test]
    fn file_given_by_name_becomes_one_track() {
        let directory = folder(&["a.flac", "b.flac"]);

        assert_eq!(found(&directory, &["b.flac"]), ["b.flac"]);
    }

    // nornheim: SOFT-24/AC5
    #[test]
    fn file_given_by_name_is_taken_whatever_its_extension() {
        let directory = folder(&["tune.xyz"]);

        assert_eq!(found(&directory, &["tune.xyz"]), ["tune.xyz"]);
    }

    // nornheim: SOFT-24/AC3
    #[test]
    fn folder_gives_its_files_with_a_listed_extension() {
        let directory = folder(&["a.flac", "cover.jpg", "b.MP3", "notes.txt"]);

        assert_eq!(found(&directory, &[""]), ["a.flac", "b.MP3"]);
    }

    // nornheim: SOFT-24/AC3
    #[test]
    fn folder_gives_the_files_of_the_folders_in_it() {
        let directory = folder(&["one/a.flac", "one/deeper/b.flac", "two/c.flac"]);

        assert_eq!(
            found(&directory, &[""]),
            ["one/a.flac", "one/deeper/b.flac", "two/c.flac"]
        );
    }

    // nornheim: SOFT-24/AC3
    #[test]
    fn folder_gives_numbered_files_in_the_order_of_their_numbers() {
        let directory = folder(&[
            "10.flac",
            "9.flac",
            "1.flac",
            "Disc 2/1.flac",
            "Disc 10/1.flac",
        ]);

        assert_eq!(
            found(&directory, &[""]),
            [
                "1.flac",
                "9.flac",
                "10.flac",
                "Disc 2/1.flac",
                "Disc 10/1.flac"
            ]
        );
    }

    // nornheim: SOFT-24/AC3
    #[test]
    fn hidden_files_and_folders_are_passed_over() {
        let directory = folder(&[".hidden.flac", ".cache/a.flac", "b.flac"]);

        assert_eq!(found(&directory, &[""]), ["b.flac"]);
    }

    // nornheim: SOFT-24/AC2
    #[test]
    fn playlist_given_by_name_gives_the_tracks_it_lists_in_its_order() {
        let directory = folder(&["b.flac", "a.flac"]);
        std::fs::write(
            directory.path().join("mix.m3u8"),
            "#EXTM3U\nb.flac\nhttps://example.com/stream\na.flac\n",
        )
        .unwrap();

        assert_eq!(found(&directory, &["mix.m3u8"]), ["b.flac", "a.flac"]);
    }

    // nornheim: SOFT-24
    #[test]
    fn playlist_inside_a_folder_is_passed_over_when_the_folder_is_walked() {
        let directory = folder(&["a.flac"]);
        std::fs::write(directory.path().join("mix.m3u8"), "a.flac\na.flac\n").unwrap();

        assert_eq!(found(&directory, &[""]), ["a.flac"]);
    }

    // nornheim: SOFT-24/AC2
    #[test]
    fn sources_are_expanded_in_the_order_given() {
        let directory = folder(&["z/a.flac", "b.flac"]);

        assert_eq!(found(&directory, &["z", "b.flac"]), ["z/a.flac", "b.flac"]);
    }

    // nornheim: SOFT-24/AC3
    #[cfg(unix)]
    #[test]
    fn link_back_to_a_folder_above_is_passed_over() {
        let directory = folder(&["album/a.flac"]);
        std::os::unix::fs::symlink(directory.path(), directory.path().join("album/loop")).unwrap();

        assert_eq!(found(&directory, &[""]), ["album/a.flac"]);
    }

    // nornheim: SOFT-24/AC3
    #[cfg(unix)]
    #[test]
    fn link_to_a_folder_elsewhere_is_followed() {
        let directory = folder(&["real/a.flac", "shelf/keep.txt"]);
        std::os::unix::fs::symlink(
            directory.path().join("real"),
            directory.path().join("shelf/linked"),
        )
        .unwrap();

        assert_eq!(found(&directory, &["shelf"]), ["shelf/linked/a.flac"]);
    }

    // nornheim: SOFT-24/AC8
    #[cfg(unix)]
    #[test]
    fn file_whose_name_is_not_unicode_is_found_under_the_name_it_has() {
        use std::os::unix::ffi::OsStringExt;
        let directory = TempDir::new().unwrap();
        let name = std::ffi::OsString::from_vec(b"caf\xe9.flac".to_vec());
        std::fs::write(directory.path().join(&name), b"").unwrap();

        let mut tracks = Vec::new();
        expand(
            &[directory.path().to_owned()],
            &audio(),
            &AtomicBool::new(false),
            |batch| tracks.extend(batch),
        );

        assert_eq!(tracks, [TrackRef::file(directory.path().join(name))]);
    }

    // nornheim: SOFT-24/AC2
    #[test]
    fn tracks_are_handed_over_in_batches_as_they_are_found() {
        let names: Vec<String> = (0..150).map(|number| format!("{number}.flac")).collect();
        let directory = folder(&names.iter().map(String::as_str).collect::<Vec<_>>());

        let mut sizes = Vec::new();
        expand(
            &[directory.path().to_owned()],
            &audio(),
            &AtomicBool::new(false),
            |batch| sizes.push(batch.len()),
        );

        assert_eq!(sizes, [BATCH, BATCH, 150 - 2 * BATCH]);
    }

    // nornheim: SOFT-24/AC2
    #[test]
    fn walk_cancelled_after_its_first_batch_hands_over_that_batch_only() {
        let names: Vec<String> = (0..500).map(|number| format!("{number}/a.flac")).collect();
        let directory = folder(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let cancelled = AtomicBool::new(false);

        let mut batches = 0;
        expand(&[directory.path().to_owned()], &audio(), &cancelled, |_| {
            batches += 1;
            cancelled.store(true, Relaxed);
        });

        assert_eq!(batches, 1);
    }

    // nornheim: SOFT-24/AC4
    #[test]
    fn folder_of_ten_thousand_files_is_listed_within_a_second() {
        let directory = TempDir::new().unwrap();
        for album in 0..100 {
            let folder = directory.path().join(format!("Album {album}"));
            std::fs::create_dir(&folder).unwrap();
            for track in 0..100 {
                std::fs::write(folder.join(format!("{track} - Track.flac")), b"").unwrap();
            }
        }

        let started = Instant::now();
        let mut count = 0;
        expand(
            &[directory.path().to_owned()],
            &audio(),
            &AtomicBool::new(false),
            |batch| count += batch.len(),
        );
        let taken = started.elapsed();

        assert!(
            count == 10_000 && taken.as_secs_f64() < 1.0,
            "{count} files were listed in {taken:?}"
        );
    }
}
