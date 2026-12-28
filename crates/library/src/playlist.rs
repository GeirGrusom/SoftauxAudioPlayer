//! Playlists: saved, ordered lists of track references.
//!
//! The player writes M3U8. It reads M3U8, M3U in a legacy encoding, and
//! PLS. What it does not understand in a file it keeps, and writes back.

use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use crate::natural::compare_names;
use crate::track::TrackRef;

/// The extension of the playlists the player writes.
pub const EXTENSION: &str = "m3u8";

/// The comment line that carries what M3U has no place for. Other players
/// pass over it.
const OWN_TAG: &str = "#EXTSOFTAUX:";

/// What a playlist entry points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Track(TrackRef),
    /// A location on a network. Kept, and shown as unsupported.
    Url(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistEntry {
    pub target: Target,
    /// The text to show for the entry before its file has been read.
    pub title: Option<String>,
    pub duration: Option<Duration>,
}

impl PlaylistEntry {
    pub fn track(track: TrackRef) -> Self {
        Self {
            target: Target::Track(track),
            title: None,
            duration: None,
        }
    }
}

/// Whether a playlist entry can be played, as far as can be told without
/// playing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryStatus {
    Present,
    /// The file is not there now. The entry stays in the playlist.
    Missing,
    /// The entry is a network location, which the player does not play.
    Unsupported,
}

impl PlaylistEntry {
    /// Looks at the disk.
    pub fn status(&self) -> EntryStatus {
        match &self.target {
            Target::Url(_) => EntryStatus::Unsupported,
            Target::Track(track) if track.path.is_file() => EntryStatus::Present,
            Target::Track(_) => EntryStatus::Missing,
        }
    }
}

/// One thing in a playlist file, in the order of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Entry(PlaylistEntry),
    /// A comment line the player does not understand, as it stood.
    Comment(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Playlist {
    pub items: Vec<Item>,
}

impl Playlist {
    pub fn of_tracks(tracks: impl IntoIterator<Item = TrackRef>) -> Self {
        Self {
            items: tracks
                .into_iter()
                .map(|track| Item::Entry(PlaylistEntry::track(track)))
                .collect(),
        }
    }

    pub fn entries(&self) -> impl Iterator<Item = &PlaylistEntry> {
        self.items.iter().filter_map(|item| match item {
            Item::Entry(entry) => Some(entry),
            Item::Comment(_) => None,
        })
    }

    /// The tracks of the playlist in order, without the entries that are
    /// not tracks.
    pub fn tracks(&self) -> impl Iterator<Item = &TrackRef> {
        self.entries().filter_map(|entry| match &entry.target {
            Target::Track(track) => Some(track),
            Target::Url(_) => None,
        })
    }
}

/// The characters Windows-1252 has where Latin-1 has control codes.
const WINDOWS_1252: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
    '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

/// The text of a playlist file. A file that is valid UTF-8 is read as
/// that, with or without a byte order mark. Any other is taken to be in the
/// Western European encoding old playlists are usually in.
pub fn decode_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.strip_prefix('\u{feff}').unwrap_or(text).to_owned(),
        Err(_) => bytes
            .iter()
            .map(|byte| match byte {
                0x80..=0x9f => WINDOWS_1252[usize::from(byte - 0x80)],
                _ => char::from(*byte),
            })
            .collect(),
    }
}

fn percent_decode(text: &str) -> Option<Vec<u8>> {
    let encoded = text.as_bytes();
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut index = 0;
    while index < encoded.len() {
        if encoded[index] == b'%' {
            let hex = std::str::from_utf8(encoded.get(index + 1..index + 3)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            bytes.push(encoded[index]);
            index += 1;
        }
    }
    Some(bytes)
}

#[cfg(unix)]
fn path_of_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Some(std::ffi::OsString::from_vec(bytes).into())
}

#[cfg(not(unix))]
fn path_of_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    Some(String::from_utf8(bytes).ok()?.into())
}

/// A path without `.` and `..` in it, worked out from the text alone.
fn tidy(path: &Path) -> PathBuf {
    let mut tidy = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                tidy.pop();
            }
            part => tidy.push(part),
        }
    }
    tidy
}

/// What a location written in a playlist points at. A path that is not
/// absolute is taken from the playlist's own folder.
fn target(location: &str, folder: &Path) -> Target {
    if let Some(rest) = location.strip_prefix("file://") {
        // After the scheme comes a host, which is empty or "localhost".
        let path = rest.strip_prefix("localhost").unwrap_or(rest);
        if let Some(path) = percent_decode(path).and_then(path_of_bytes) {
            return Target::Track(TrackRef { path, subsong: 0 });
        }
    }
    let scheme = location.split_once("://").map(|(scheme, _)| scheme);
    if scheme.is_some_and(|scheme| {
        !scheme.is_empty()
            && scheme
                .chars()
                .all(|character| character.is_ascii_alphanumeric())
    }) {
        return Target::Url(location.to_owned());
    }
    // A playlist made on Windows separates folders with backslashes.
    let location = if cfg!(not(windows)) && !location.contains('/') {
        location.replace('\\', "/")
    } else {
        location.to_owned()
    };
    let path = Path::new(&location);
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        folder.join(path)
    };
    Target::Track(TrackRef {
        path: tidy(&path),
        subsong: 0,
    })
}

/// The length written in a playlist: seconds, where zero and below mean it
/// is not known.
fn length(text: &str) -> Option<Duration> {
    let seconds: f64 = text.trim().parse().ok()?;
    (seconds > 0.0 && seconds.is_finite()).then(|| Duration::from_secs_f64(seconds))
}

/// Reads an M3U or M3U8 playlist that is in `folder`.
pub fn parse_m3u(text: &str, folder: &Path) -> Playlist {
    let mut items = Vec::new();
    let mut title = None;
    let mut duration = None;
    let mut subsong = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line == "#EXTM3U" {
            continue;
        }
        if let Some(information) = line.strip_prefix("#EXTINF:") {
            let (seconds, text) = information.split_once(',').unwrap_or((information, ""));
            duration = length(seconds);
            title = Some(text.trim().to_owned()).filter(|title| !title.is_empty());
        } else if let Some(own) = line.strip_prefix(OWN_TAG) {
            subsong = own
                .split(',')
                .find_map(|field| field.trim().strip_prefix("subsong="))
                .and_then(|number| number.parse().ok())
                .unwrap_or(0);
        } else if line.starts_with('#') {
            items.push(Item::Comment(line.to_owned()));
        } else {
            let mut target = target(line, folder);
            if let Target::Track(track) = &mut target {
                track.subsong = subsong;
            }
            items.push(Item::Entry(PlaylistEntry {
                target,
                title: title.take(),
                duration: duration.take(),
            }));
            subsong = 0;
        }
    }
    Playlist { items }
}

/// Reads a PLS playlist that is in `folder`.
pub fn parse_pls(text: &str, folder: &Path) -> Playlist {
    // Entries are numbered, and their lines may come in any order.
    let mut entries: Vec<(u32, PlaylistEntry)> = Vec::new();
    let entry = |number: u32, entries: &mut Vec<(u32, PlaylistEntry)>| -> usize {
        match entries.iter().position(|(existing, _)| *existing == number) {
            Some(index) => index,
            None => {
                entries.push((
                    number,
                    PlaylistEntry {
                        target: Target::Url(String::new()),
                        title: None,
                        duration: None,
                    },
                ));
                entries.len() - 1
            }
        }
    };
    let mut located = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line.trim().split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
        let numbered = |prefix: &str| key.strip_prefix(prefix)?.parse::<u32>().ok();
        if let Some(number) = numbered("file") {
            let index = entry(number, &mut entries);
            entries[index].1.target = target(value, folder);
            located.push(number);
        } else if let Some(number) = numbered("title") {
            let index = entry(number, &mut entries);
            entries[index].1.title = Some(value.to_owned()).filter(|title| !title.is_empty());
        } else if let Some(number) = numbered("length") {
            let index = entry(number, &mut entries);
            entries[index].1.duration = length(value);
        }
    }
    entries.retain(|(number, _)| located.contains(number));
    entries.sort_by_key(|(number, _)| *number);
    Playlist {
        items: entries
            .into_iter()
            .map(|(_, entry)| Item::Entry(entry))
            .collect(),
    }
}

/// Whether a file is a playlist the player reads, by its extension.
pub fn is_playlist(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["m3u8", "m3u", "pls"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// Loads a playlist file.
pub fn load(path: &Path) -> io::Result<Playlist> {
    let text = decode_text(&std::fs::read(path)?);
    let folder = path.parent().unwrap_or(Path::new(""));
    let pls = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pls"));
    Ok(if pls {
        parse_pls(&text, folder)
    } else {
        parse_m3u(&text, folder)
    })
}

/// A file's location as a `file:` URL, for a path that is not text.
#[cfg(unix)]
fn file_url(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut url = String::from("file://");
    for byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(byte) {
            url.push(char::from(*byte));
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

#[cfg(not(unix))]
fn file_url(path: &Path) -> String {
    format!("file://{}", path.to_string_lossy())
}

/// The playlist as M3U8 text. With `relative_to`, the folder the playlist
/// is saved in, a track under that folder is written relative to it, so
/// that a music folder with its playlist can be moved. Without, every path
/// is absolute.
pub fn to_m3u8(playlist: &Playlist, relative_to: Option<&Path>) -> String {
    let mut text = String::from("#EXTM3U\n");
    for item in &playlist.items {
        let entry = match item {
            Item::Comment(comment) => {
                text.push_str(comment);
                text.push('\n');
                continue;
            }
            Item::Entry(entry) => entry,
        };
        if entry.title.is_some() || entry.duration.is_some() {
            let seconds = entry
                .duration
                .map_or(-1, |duration| duration.as_secs_f64().round() as i64);
            // A title is one line.
            let title = entry
                .title
                .as_deref()
                .unwrap_or("")
                .replace(['\n', '\r'], " ");
            text.push_str(&format!("#EXTINF:{seconds},{title}\n"));
        }
        match &entry.target {
            Target::Url(url) => text.push_str(url),
            Target::Track(track) => {
                if track.subsong != 0 {
                    text.push_str(&format!("{OWN_TAG}subsong={}\n", track.subsong));
                }
                let path = relative_to
                    .and_then(|folder| track.path.strip_prefix(folder).ok())
                    .unwrap_or(&track.path);
                match path.to_str() {
                    // A name that would read as a comment, or holds a line
                    // break, is written as a URL as well.
                    Some(path) if !path.starts_with('#') && !path.contains(['\n', '\r']) => {
                        text.push_str(path);
                    }
                    _ => text.push_str(&file_url(&track.path)),
                }
            }
        }
        text.push('\n');
    }
    text
}

/// Saves a playlist as M3U8 at `path`. The file is written under another
/// name and renamed into place, so that a crash cannot leave half a
/// playlist. `relative` is for a playlist outside the player's own folder.
pub fn save(path: &Path, playlist: &Playlist, relative: bool) -> io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new(""));
    let text = to_m3u8(playlist, relative.then_some(folder));
    let mut partial = path.as_os_str().to_owned();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    std::fs::write(&partial, text)?;
    std::fs::rename(&partial, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&partial);
    })
}

/// Why something could not be done with one of the player's own playlists.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("`{0}` cannot be the name of a playlist")]
    InvalidName(String),
    #[error("there is already a playlist named `{0}`")]
    NameTaken(String),
    #[error("there is no playlist named `{0}`")]
    NotFound(String),
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// The player's own playlists: the M3U8 files in a per-user folder, each
/// known by its file name without the extension.
#[derive(Debug, Clone)]
pub struct PlaylistStore {
    folder: PathBuf,
}

impl PlaylistStore {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    fn path(&self, name: &str) -> Result<PathBuf, StoreError> {
        let usable = !name.trim().is_empty()
            && !name.starts_with('.')
            && !name.contains(['/', '\\', '\0', '\n', '\r']);
        if !usable {
            return Err(StoreError::InvalidName(name.to_owned()));
        }
        Ok(self.folder.join(format!("{name}.{EXTENSION}")))
    }

    fn existing(&self, name: &str) -> Result<PathBuf, StoreError> {
        let path = self.path(name)?;
        if path.is_file() {
            Ok(path)
        } else {
            Err(StoreError::NotFound(name.to_owned()))
        }
    }

    /// The names of the playlists, in natural order. A folder that is not
    /// there yet holds none.
    pub fn list(&self) -> Result<Vec<String>, StoreError> {
        let listing = match std::fs::read_dir(&self.folder) {
            Ok(listing) => listing,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut names: Vec<String> = listing
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
            })
            .filter_map(|path| Some(path.file_stem()?.to_str()?.to_owned()))
            .filter(|name| !name.starts_with('.'))
            .collect();
        names.sort_by(|a, b| compare_names(a.as_ref(), b.as_ref()));
        Ok(names)
    }

    pub fn load(&self, name: &str) -> Result<Playlist, StoreError> {
        Ok(load(&self.existing(name)?)?)
    }

    /// Saves a playlist under a name, in place of one that has it. Paths
    /// are written absolute.
    pub fn save(&self, name: &str, playlist: &Playlist) -> Result<(), StoreError> {
        let path = self.path(name)?;
        std::fs::create_dir_all(&self.folder)?;
        Ok(save(&path, playlist, false)?)
    }

    pub fn rename(&self, name: &str, new_name: &str) -> Result<(), StoreError> {
        let from = self.existing(name)?;
        let to = self.path(new_name)?;
        if to.exists() {
            return Err(StoreError::NameTaken(new_name.to_owned()));
        }
        Ok(std::fs::rename(from, to)?)
    }

    pub fn delete(&self, name: &str) -> Result<(), StoreError> {
        Ok(std::fs::remove_file(self.existing(name)?)?)
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn track(path: &str) -> TrackRef {
        TrackRef {
            path: path.into(),
            subsong: 0,
        }
    }

    fn entry(path: &str, title: Option<&str>, seconds: Option<u64>) -> Item {
        Item::Entry(PlaylistEntry {
            target: Target::Track(track(path)),
            title: title.map(str::to_owned),
            duration: seconds.map(Duration::from_secs),
        })
    }

    fn music() -> &'static Path {
        Path::new("/music")
    }

    // Reading M3U

    // nornheim: SOFT-26/AC2
    #[test]
    fn m3u_entry_with_extinf_has_its_title_and_duration() {
        let playlist = parse_m3u(
            "#EXTM3U\n#EXTINF:337,Miles Davis - Blue in Green\n/music/blue.flac\n",
            music(),
        );

        assert_eq!(
            playlist.items,
            [entry(
                "/music/blue.flac",
                Some("Miles Davis - Blue in Green"),
                Some(337)
            )]
        );
    }

    // nornheim: SOFT-26/AC2
    #[test]
    fn m3u_entry_without_extinf_is_a_track_with_nothing_known_about_it() {
        let playlist = parse_m3u("/music/a.flac\n/music/b.flac\n", music());

        assert_eq!(
            playlist.items,
            [
                entry("/music/a.flac", None, None),
                entry("/music/b.flac", None, None)
            ]
        );
    }

    // nornheim: SOFT-26/AC3
    #[test]
    fn m3u_relative_path_is_taken_from_the_playlists_folder() {
        let playlist = parse_m3u("Kind of Blue/01.flac\n../other/x.flac\n", music());

        assert_eq!(
            playlist.tracks().cloned().collect::<Vec<_>>(),
            [track("/music/Kind of Blue/01.flac"), track("/other/x.flac")]
        );
    }

    // nornheim: SOFT-26/AC2
    #[test]
    fn m3u_length_of_minus_one_is_read_as_not_known() {
        let playlist = parse_m3u("#EXTINF:-1,Live stream\n/music/a.flac\n", music());

        assert_eq!(
            playlist.items,
            [entry("/music/a.flac", Some("Live stream"), None)]
        );
    }

    // nornheim: SOFT-26/AC4
    #[test]
    fn m3u_subsong_line_sets_the_subsong_of_the_entry_after_it() {
        let playlist = parse_m3u(
            "#EXTSOFTAUX:subsong=4\n/music/tune.mod\n/music/other.mod\n",
            music(),
        );

        assert_eq!(
            playlist
                .tracks()
                .map(|track| track.subsong)
                .collect::<Vec<_>>(),
            [4, 0]
        );
    }

    // nornheim: SOFT-26/AC5
    #[test]
    fn m3u_url_entry_is_kept_as_a_url() {
        let playlist = parse_m3u("https://example.com/stream.mp3\n", music());

        assert_eq!(
            playlist.items,
            [Item::Entry(PlaylistEntry {
                target: Target::Url("https://example.com/stream.mp3".into()),
                title: None,
                duration: None,
            })]
        );
    }

    // nornheim: SOFT-26
    #[test]
    fn m3u_file_url_is_read_as_the_file_it_names() {
        let playlist = parse_m3u("file:///music/My%20Song.flac\n", music());

        assert_eq!(
            playlist.tracks().cloned().collect::<Vec<_>>(),
            [track("/music/My Song.flac")]
        );
    }

    // nornheim: SOFT-26/AC6
    #[test]
    fn m3u_comment_the_player_does_not_know_is_kept_where_it_stood() {
        let playlist = parse_m3u(
            "#EXTM3U\n#PLAYLIST:Favourites\n/music/a.flac\n#EXTGRP:Slow\n/music/b.flac\n",
            music(),
        );

        assert_eq!(
            playlist.items,
            [
                Item::Comment("#PLAYLIST:Favourites".into()),
                entry("/music/a.flac", None, None),
                Item::Comment("#EXTGRP:Slow".into()),
                entry("/music/b.flac", None, None),
            ]
        );
    }

    // nornheim: SOFT-26/AC2
    #[cfg(not(windows))]
    #[test]
    fn m3u_path_with_backslashes_is_read_with_them_as_folder_separators() {
        let playlist = parse_m3u("Kind of Blue\\01.flac\n", music());

        assert_eq!(
            playlist.tracks().cloned().collect::<Vec<_>>(),
            [track("/music/Kind of Blue/01.flac")]
        );
    }

    // Encodings

    // nornheim: SOFT-26/AC2
    #[test]
    fn text_that_is_utf8_is_read_as_utf8() {
        assert_eq!(decode_text("Ærø – blå".as_bytes()), "Ærø – blå");
    }

    // nornheim: SOFT-26/AC2
    #[test]
    fn utf8_byte_order_mark_is_not_part_of_the_text() {
        assert_eq!(decode_text(b"\xef\xbb\xbf#EXTM3U"), "#EXTM3U");
    }

    // nornheim: SOFT-26/AC2
    #[test]
    fn text_that_is_not_utf8_is_read_as_western_european() {
        // "Björk – Jóga" in Windows-1252.
        let legacy = b"Bj\xf6rk \x96 J\xf3ga";

        assert_eq!(decode_text(legacy), "Björk – Jóga");
    }

    // Reading PLS

    // nornheim: SOFT-26/AC2
    #[test]
    fn pls_entries_are_read_in_the_order_of_their_numbers() {
        let playlist = parse_pls(
            "[playlist]\nFile2=/music/b.flac\nTitle2=Second\nLength2=200\n\
             File1=/music/a.flac\nTitle1=First\nLength1=-1\nNumberOfEntries=2\nVersion=2\n",
            music(),
        );

        assert_eq!(
            playlist.items,
            [
                entry("/music/a.flac", Some("First"), None),
                entry("/music/b.flac", Some("Second"), Some(200)),
            ]
        );
    }

    // nornheim: SOFT-26/AC2
    #[test]
    fn pls_title_without_a_file_of_its_number_gives_no_entry() {
        let playlist = parse_pls("[playlist]\nTitle3=Orphan\nFile1=/music/a.flac\n", music());

        assert_eq!(playlist.items, [entry("/music/a.flac", None, None)]);
    }

    // Writing M3U8

    // nornheim: SOFT-26/AC2
    #[test]
    fn m3u8_carries_extinf_with_whole_seconds_and_the_title() {
        let playlist = Playlist {
            items: vec![entry("/music/blue.flac", Some("Blue in Green"), Some(337))],
        };

        assert_eq!(
            to_m3u8(&playlist, None),
            "#EXTM3U\n#EXTINF:337,Blue in Green\n/music/blue.flac\n"
        );
    }

    // nornheim: SOFT-26/AC2
    #[test]
    fn m3u8_entry_with_nothing_known_about_it_is_its_path_alone() {
        let playlist = Playlist {
            items: vec![entry("/music/a.flac", None, None)],
        };

        assert_eq!(to_m3u8(&playlist, None), "#EXTM3U\n/music/a.flac\n");
    }

    // nornheim: SOFT-26/AC4
    #[test]
    fn m3u8_writes_the_subsong_in_a_comment_line_before_the_entry() {
        let playlist = Playlist::of_tracks([TrackRef {
            path: "/music/tune.mod".into(),
            subsong: 4,
        }]);

        assert_eq!(
            to_m3u8(&playlist, None),
            "#EXTM3U\n#EXTSOFTAUX:subsong=4\n/music/tune.mod\n"
        );
    }

    // nornheim: SOFT-26/AC3
    #[test]
    fn m3u8_for_a_playlist_elsewhere_writes_tracks_under_its_folder_relative_to_it() {
        let playlist = Playlist::of_tracks([track("/music/album/01.flac"), track("/other/x.flac")]);

        assert_eq!(
            to_m3u8(&playlist, Some(music())),
            "#EXTM3U\nalbum/01.flac\n/other/x.flac\n"
        );
    }

    // nornheim: SOFT-26/AC5, SOFT-26/AC6
    #[test]
    fn m3u8_keeps_urls_and_unknown_comments_as_they_were_read() {
        let directory = TempDir::new().unwrap();
        let text = "#EXTM3U\n#PLAYLIST:Mix\nhttps://example.com/a.mp3\n#EXTGRP:Slow\nb.flac\n";

        assert_eq!(
            to_m3u8(&parse_m3u(text, directory.path()), Some(directory.path())),
            text
        );
    }

    // nornheim: SOFT-26
    #[cfg(unix)]
    #[test]
    fn m3u8_writes_a_path_that_is_not_text_as_a_percent_encoded_file_url() {
        use std::os::unix::ffi::OsStringExt;
        let path: PathBuf = std::ffi::OsString::from_vec(b"/music/caf\xe9.flac".to_vec()).into();
        let playlist = Playlist::of_tracks([TrackRef {
            path: path.clone(),
            subsong: 0,
        }]);

        let text = to_m3u8(&playlist, None);

        assert_eq!(text, "#EXTM3U\nfile:///music/caf%E9.flac\n");
    }

    // nornheim: SOFT-26
    #[cfg(unix)]
    #[test]
    fn path_that_is_not_text_reads_back_from_m3u8_as_the_same_path() {
        use std::os::unix::ffi::OsStringExt;
        let path: PathBuf = std::ffi::OsString::from_vec(b"/music/caf\xe9.flac".to_vec()).into();
        let playlist = Playlist::of_tracks([TrackRef { path, subsong: 0 }]);

        let read = parse_m3u(&to_m3u8(&playlist, None), music());

        assert_eq!(read, playlist);
    }

    // Files

    // nornheim: SOFT-26/AC5
    #[test]
    fn entry_whose_file_is_there_is_present() {
        let directory = TempDir::new().unwrap();
        let file = directory.path().join("a.flac");
        std::fs::write(&file, b"").unwrap();

        assert_eq!(
            PlaylistEntry::track(TrackRef::file(file)).status(),
            EntryStatus::Present
        );
    }

    // nornheim: SOFT-26/AC5
    #[test]
    fn entry_whose_file_is_gone_is_missing() {
        let directory = TempDir::new().unwrap();

        let entry = PlaylistEntry::track(TrackRef::file(directory.path().join("gone.flac")));

        assert_eq!(entry.status(), EntryStatus::Missing);
    }

    // nornheim: SOFT-26/AC5
    #[test]
    fn entry_that_is_a_url_is_unsupported() {
        let playlist = parse_m3u("https://example.com/a.mp3\n", music());

        assert_eq!(
            playlist.entries().next().unwrap().status(),
            EntryStatus::Unsupported
        );
    }

    // nornheim: SOFT-26/AC5
    #[test]
    fn loaded_playlist_keeps_an_entry_whose_file_is_missing() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("mix.m3u8");
        std::fs::write(&path, "gone.flac\n").unwrap();

        let playlist = load(&path).unwrap();

        assert_eq!(
            playlist.tracks().cloned().collect::<Vec<_>>(),
            [TrackRef {
                path: directory.path().join("gone.flac"),
                subsong: 0
            }]
        );
    }

    // nornheim: SOFT-26/AC3
    #[test]
    fn playlist_saved_elsewhere_loads_as_the_same_tracks_after_its_folder_is_moved() {
        let directory = TempDir::new().unwrap();
        let before = directory.path().join("before");
        std::fs::create_dir(&before).unwrap();
        let playlist = Playlist::of_tracks([TrackRef::file(before.join("album/01.flac"))]);
        save(&before.join("mix.m3u8"), &playlist, true).unwrap();
        let after = directory.path().join("after");
        std::fs::rename(&before, &after).unwrap();

        let loaded = load(&after.join("mix.m3u8")).unwrap();

        assert_eq!(
            loaded.tracks().cloned().collect::<Vec<_>>(),
            [TrackRef::file(after.join("album/01.flac"))]
        );
    }

    // nornheim: SOFT-26/AC7
    #[test]
    fn saved_playlist_is_the_only_file_left_in_its_folder() {
        let directory = TempDir::new().unwrap();

        save(
            &directory.path().join("mix.m3u8"),
            &Playlist::default(),
            true,
        )
        .unwrap();

        let names: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["mix.m3u8"]);
    }

    // nornheim: SOFT-26/AC2
    #[test]
    fn pls_file_is_loaded_by_its_extension() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("old.pls");
        std::fs::write(&path, "[playlist]\nFile1=a.flac\nTitle1=A\n").unwrap();

        let playlist = load(&path).unwrap();

        assert_eq!(
            playlist.entries().next().unwrap().title.as_deref(),
            Some("A")
        );
    }

    // The player's own playlists

    fn store() -> (TempDir, PlaylistStore) {
        let directory = TempDir::new().unwrap();
        let store = PlaylistStore::new(directory.path().join("playlists"));
        (directory, store)
    }

    fn mix() -> Playlist {
        Playlist {
            items: vec![
                Item::Entry(PlaylistEntry {
                    target: Target::Track(TrackRef::file("/music/a.flac")),
                    title: Some("A".into()),
                    duration: Some(Duration::from_secs(100)),
                }),
                Item::Comment("#EXTGRP:Slow".into()),
                Item::Entry(PlaylistEntry {
                    target: Target::Track(TrackRef::file("/music/b.flac")),
                    title: None,
                    duration: None,
                }),
            ],
        }
    }

    // nornheim: SOFT-26/AC1
    #[test]
    fn store_without_a_folder_yet_lists_no_playlists() {
        let (_directory, store) = store();

        assert_eq!(store.list().unwrap(), Vec::<String>::new());
    }

    // nornheim: SOFT-26/AC1
    #[test]
    fn saved_playlist_loads_as_it_was_saved() {
        let (_directory, store) = store();
        store.save("Mix", &mix()).unwrap();

        assert_eq!(store.load("Mix").unwrap(), mix());
    }

    // nornheim: SOFT-26/AC1
    #[test]
    fn saved_playlists_are_listed_by_name_in_natural_order() {
        let (_directory, store) = store();
        for name in ["Mix 10", "Mix 2", "Ambient"] {
            store.save(name, &mix()).unwrap();
        }

        assert_eq!(store.list().unwrap(), ["Ambient", "Mix 2", "Mix 10"]);
    }

    // nornheim: SOFT-26/AC1
    #[test]
    fn renamed_playlist_is_listed_under_its_new_name() {
        let (_directory, store) = store();
        store.save("Mix", &mix()).unwrap();

        store.rename("Mix", "Evening").unwrap();

        assert_eq!(store.list().unwrap(), ["Evening"]);
    }

    // nornheim: SOFT-26/AC1
    #[test]
    fn rename_to_a_name_that_is_taken_is_refused_naming_it() {
        let (_directory, store) = store();
        store.save("Mix", &mix()).unwrap();
        store.save("Evening", &mix()).unwrap();

        let renamed = store.rename("Mix", "Evening");

        assert!(matches!(renamed, Err(StoreError::NameTaken(name)) if name == "Evening"));
    }

    // nornheim: SOFT-26/AC1
    #[test]
    fn deleted_playlist_is_no_longer_listed() {
        let (_directory, store) = store();
        store.save("Mix", &mix()).unwrap();
        store.save("Evening", &mix()).unwrap();

        store.delete("Mix").unwrap();

        assert_eq!(store.list().unwrap(), ["Evening"]);
    }

    // nornheim: SOFT-26/AC1
    #[test]
    fn name_with_a_folder_separator_is_refused_naming_it() {
        let (_directory, store) = store();

        let saved = store.save("../escape", &mix());

        assert!(matches!(saved, Err(StoreError::InvalidName(name)) if name == "../escape"));
    }

    // nornheim: SOFT-26/AC1
    #[test]
    fn loading_a_playlist_that_is_not_there_is_refused_naming_it() {
        let (_directory, store) = store();

        let loaded = store.load("Nope");

        assert!(matches!(loaded, Err(StoreError::NotFound(name)) if name == "Nope"));
    }
}
