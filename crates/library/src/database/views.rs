//! The library's views: its tracks by artist, album and genre, a range of
//! rows at a time.
//!
//! Design: "Indexed Library Design" in Nornheim Architect, under "Views".
//!
//! There is no table of albums or of artists. An album is what its tracks
//! say it is: the tracks listed under the same artist with the same album
//! title. Names are grouped and ordered folded, and shown in the spelling
//! most of the tracks have.

use std::time::Duration;

use rusqlite::{OptionalExtension, params};

use super::{DatabaseError, Reader, VARIOUS_ARTISTS};
use crate::source::{ContainerId, ItemKey};

/// The rows of a view from `offset` on, at most `limit` of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub offset: u64,
    pub limit: u32,
}

impl Range {
    /// The first `limit` rows.
    pub fn first(limit: u32) -> Self {
        Self { offset: 0, limit }
    }
}

/// Some rows of a view, and how many rows the view has in all.
#[derive(Debug, Clone, PartialEq)]
pub struct Page<Row> {
    pub rows: Vec<Row>,
    pub total: u64,
}

/// What an artist is shown as. The words for the two that are not names
/// are the window's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtistName {
    Named(String),
    /// Compilations: albums whose tracks are by different artists.
    Various,
    /// Tracks that name no artist.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistRow {
    /// What the artist's albums are found by.
    pub key: String,
    pub name: ArtistName,
    /// How many albums the artist has, the tracks without an album not
    /// counted as one.
    pub albums: u32,
}

/// What an album is found by: the artist it is listed under and its title,
/// both folded. Without a title it is the artist's tracks that name no
/// album.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AlbumKey {
    pub artist: String,
    pub album: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumRow {
    pub key: AlbumKey,
    /// `None` for the tracks that name no album.
    pub title: Option<String>,
    pub artist: ArtistName,
    /// The earliest date among its tracks.
    pub date: Option<String>,
    pub tracks: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRow {
    pub item: ItemKey,
    pub subsong: u32,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub duration: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenreRow {
    /// What the genre's albums are found by.
    pub key: String,
    pub name: String,
    pub albums: u32,
}

/// Which albums.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Albums {
    All,
    /// Those listed under an artist, by the artist's key.
    Of(String),
    /// Those with a track of a genre, by the genre's key.
    In(String),
}

/// Whose tracks, for playing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TracksOf {
    Album(AlbumKey),
    /// Everything listed under an artist, by the artist's key.
    Artist(String),
}

/// Artists and albums in the order they are shown: by name, with the tracks
/// that name no artist, and those that name no album, after the rest.
const ALBUM_ORDER: &str = "filed_sort, filed_under, album_folded IS NULL, min(date) IS NULL, \
                           min(date), album_folded";

/// Tracks in the order an album plays: by disc, then by track number, then
/// by where they are.
const TRACK_ORDER: &str = "disc_number IS NULL, disc_number, track_number IS NULL, track_number, \
                           files.container, files.item, tracks.subsong";

impl Reader {
    /// The name an artist is shown under: of the names that fold to the
    /// key, the one most tracks have.
    pub(super) fn artist_name(&self, key: &str) -> Result<ArtistName, DatabaseError> {
        if key.is_empty() {
            return Ok(ArtistName::Unknown);
        }
        if key == VARIOUS_ARTISTS {
            return Ok(ArtistName::Various);
        }
        let name: Option<String> = self
            .connection
            .prepare_cached(
                "SELECT coalesce(album_artist, artist) AS name FROM tracks
                 WHERE filed_under = ?1 AND coalesce(album_artist_folded, artist_folded) = ?1
                 GROUP BY name ORDER BY count(*) DESC, name LIMIT 1",
            )?
            .query_row([key], |row| row.get(0))
            .optional()?;
        Ok(name.map_or(ArtistName::Unknown, ArtistName::Named))
    }

    fn count(
        &self,
        query: &str,
        parameters: &[&dyn rusqlite::ToSql],
    ) -> Result<u64, DatabaseError> {
        let count: i64 = self
            .connection
            .prepare_cached(query)?
            .query_row(parameters, |row| row.get(0))?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// Every artist something is listed under, by name.
    pub fn artists(&self, range: Range) -> Result<Page<ArtistRow>, DatabaseError> {
        let total = self.count(
            "SELECT count(DISTINCT filed_under) FROM tracks WHERE filed_under IS NOT NULL",
            &[],
        )?;
        let keys: Vec<(String, u32)> = self
            .connection
            .prepare_cached(
                "SELECT filed_under, count(DISTINCT album_folded) FROM tracks
                 WHERE filed_under IS NOT NULL
                 GROUP BY filed_sort, filed_under ORDER BY filed_sort, filed_under
                 LIMIT ?1 OFFSET ?2",
            )?
            .query_map(params![range.limit, range.offset as i64], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let rows = keys
            .into_iter()
            .map(|(key, albums)| {
                Ok(ArtistRow {
                    name: self.artist_name(&key)?,
                    key,
                    albums,
                })
            })
            .collect::<Result<_, DatabaseError>>()?;
        Ok(Page { rows, total })
    }

    /// Albums, each with the artist it is listed under: by artist, then by
    /// date, then by title.
    pub fn albums(&self, which: &Albums, range: Range) -> Result<Page<AlbumRow>, DatabaseError> {
        // One query for every choice: a filter that is not asked for is
        // given as NULL and lets everything through.
        let (artist, genre) = match which {
            Albums::All => (None, None),
            Albums::Of(artist) => (Some(artist.as_str()), None),
            Albums::In(genre) => (None, Some(genre.as_str())),
        };
        let grouped = "FROM tracks
             WHERE filed_under IS NOT NULL AND (?1 IS NULL OR filed_under = ?1)
             GROUP BY filed_under, album_folded
             HAVING ?2 IS NULL OR sum(genre_folded IS ?2) > 0";
        let total = self.count(
            &format!("SELECT count(*) FROM (SELECT 1 {grouped})"),
            &[&artist, &genre],
        )?;
        let keys: Vec<(String, Option<String>, Option<String>, u32)> = self
            .connection
            .prepare_cached(&format!(
                "SELECT filed_under, album_folded, min(date), count(*) {grouped}
                 ORDER BY {ALBUM_ORDER} LIMIT ?3 OFFSET ?4"
            ))?
            .query_map(
                params![artist, genre, range.limit, range.offset as i64],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?
            .collect::<rusqlite::Result<_>>()?;
        let rows = keys
            .into_iter()
            .map(|(artist, album, date, tracks)| {
                self.album_row(AlbumKey { artist, album }, date, tracks)
            })
            .collect::<Result<_, DatabaseError>>()?;
        Ok(Page { rows, total })
    }

    /// An album as a row: with the title most of its tracks spell it with,
    /// and the name of the artist it is listed under.
    pub(super) fn album_row(
        &self,
        key: AlbumKey,
        date: Option<String>,
        tracks: u32,
    ) -> Result<AlbumRow, DatabaseError> {
        let title: Option<String> = self
            .connection
            .prepare_cached(
                "SELECT album FROM tracks
                 WHERE filed_under = ?1 AND album_folded = ?2
                 GROUP BY album ORDER BY count(*) DESC, album LIMIT 1",
            )?
            .query_row(params![key.artist, key.album], |row| row.get(0))
            .optional()?;
        Ok(AlbumRow {
            artist: self.artist_name(&key.artist)?,
            key,
            title,
            date,
            tracks,
        })
    }

    /// The tracks of an album, in the order it plays.
    pub fn tracks(&self, album: &AlbumKey, range: Range) -> Result<Page<TrackRow>, DatabaseError> {
        let total = self.count(
            "SELECT count(*) FROM tracks WHERE filed_under = ?1 AND album_folded IS ?2",
            &[&album.artist, &album.album],
        )?;
        let rows = self
            .connection
            .prepare_cached(&format!(
                "SELECT files.source, files.container, files.item, tracks.subsong,
                    title, artist, track_number, disc_number, duration
                 FROM tracks JOIN files ON files.id = tracks.file
                 WHERE filed_under = ?1 AND album_folded IS ?2
                 ORDER BY {TRACK_ORDER} LIMIT ?3 OFFSET ?4"
            ))?
            .query_map(
                params![album.artist, album.album, range.limit, range.offset as i64],
                |row| {
                    Ok(TrackRow {
                        item: ItemKey {
                            source: row.get(0)?,
                            container: ContainerId(row.get(1)?),
                            item: row.get(2)?,
                        },
                        subsong: row.get(3)?,
                        title: row.get(4)?,
                        artist: row.get(5)?,
                        track_number: row.get(6)?,
                        disc_number: row.get(7)?,
                        duration: row
                            .get::<_, Option<i64>>(8)?
                            .map(|nanoseconds| Duration::from_nanos(nanoseconds.unsigned_abs())),
                    })
                },
            )?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Page { rows, total })
    }

    /// Every genre a track in the library has, by name, with how many
    /// albums have a track of it.
    pub fn genres(&self, range: Range) -> Result<Page<GenreRow>, DatabaseError> {
        let total = self.count(
            "SELECT count(DISTINCT genre_folded) FROM tracks
             WHERE filed_under IS NOT NULL AND genre_folded IS NOT NULL",
            &[],
        )?;
        let keys: Vec<(String, u32)> = self
            .connection
            .prepare_cached(
                "SELECT genre_folded,
                    count(DISTINCT filed_under || char(31) || coalesce(album_folded, ''))
                 FROM tracks WHERE filed_under IS NOT NULL AND genre_folded IS NOT NULL
                 GROUP BY genre_folded ORDER BY genre_folded LIMIT ?1 OFFSET ?2",
            )?
            .query_map(params![range.limit, range.offset as i64], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let rows = keys
            .into_iter()
            .map(|(key, albums)| {
                let name: String = self
                    .connection
                    .prepare_cached(
                        "SELECT genre FROM tracks
                         WHERE filed_under IS NOT NULL AND genre_folded = ?1
                         GROUP BY genre ORDER BY count(*) DESC, genre LIMIT 1",
                    )?
                    .query_row([&key], |row| row.get(0))?;
                Ok(GenreRow { key, name, albums })
            })
            .collect::<Result<_, DatabaseError>>()?;
        Ok(Page { rows, total })
    }

    /// The tracks of an album or of an artist, in the order the views show
    /// them, for playing.
    pub fn items_of(&self, whose: &TracksOf) -> Result<Vec<(ItemKey, u32)>, DatabaseError> {
        let (artist, album, one_album) = match whose {
            TracksOf::Album(key) => (key.artist.as_str(), key.album.as_deref(), true),
            TracksOf::Artist(artist) => (artist.as_str(), None, false),
        };
        let items = self
            .connection
            .prepare_cached(&format!(
                "SELECT files.source, files.container, files.item, tracks.subsong
                 FROM tracks JOIN files ON files.id = tracks.file
                    JOIN (SELECT filed_under AS artist, album_folded AS album, min(date) AS date
                          FROM tracks WHERE filed_under = ?1 GROUP BY album_folded) AS albums
                        ON albums.album IS tracks.album_folded
                 WHERE filed_under = ?1 AND (NOT ?3 OR album_folded IS ?2)
                 ORDER BY album_folded IS NULL, albums.date IS NULL, albums.date, album_folded,
                    {TRACK_ORDER}"
            ))?
            .query_map(params![artist, album, one_album], |row| {
                Ok((
                    ItemKey {
                        source: row.get(0)?,
                        container: ContainerId(row.get(1)?),
                        item: row.get(2)?,
                    },
                    row.get(3)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(items)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;

    use tempfile::TempDir;

    use super::super::{Change, Database, RootKey, Stored};
    use super::*;
    use crate::metadata::TrackMetadata;
    use crate::source::Stamp;
    use crate::source::local;

    /// A track to put in a library: where its file is, and its tags as
    /// "key=value" with the keys artist, by (the album artist), album,
    /// title, track, disc, date and genre.
    pub fn track(path: &str, tags: &[&str]) -> Stored {
        let mut metadata = TrackMetadata::default();
        for tag in tags {
            let (key, value) = tag.split_once('=').unwrap();
            let text = Some(value.to_owned());
            match key {
                "artist" => metadata.artist = text,
                "by" => metadata.album_artist = text,
                "album" => metadata.album = text,
                "title" => metadata.title = text,
                "date" => metadata.date = text,
                "genre" => metadata.genre = text,
                "track" => metadata.track_number = value.parse().ok(),
                "disc" => metadata.disc_number = value.parse().ok(),
                _ => panic!("no tag is called {key}"),
            }
        }
        Stored {
            item: local::item(Path::new(path)),
            root: Some(root()),
            subsong: 0,
            stamp: Stamp(b"1".to_vec()),
            outcome: Ok(metadata),
        }
    }

    fn root() -> RootKey {
        RootKey {
            source: local::NAME.to_owned(),
            container: local::container(Path::new("/music")),
        }
    }

    pub struct Library {
        _folder: TempDir,
        pub database: Database,
        pub reader: Reader,
    }

    /// A library of these tracks, all under the music folder "/music".
    pub fn library(tracks: &[Stored]) -> Library {
        let folder = TempDir::new().unwrap();
        let path = folder.path().join("library.db");
        let (mut database, _) = Database::open(&path).unwrap();
        database.apply(&[Change::Roots(vec![root()])], 0).unwrap();
        let reader = Reader::open(&path).unwrap();
        let mut library = Library {
            _folder: folder,
            database,
            reader,
        };
        library.add(tracks);
        library
    }

    impl Library {
        pub fn add(&mut self, tracks: &[Stored]) {
            let changes: Vec<Change> = tracks
                .iter()
                .cloned()
                .map(|track| Change::Read(Box::new(track)))
                .collect();
            self.database.apply(&changes, 0).unwrap();
        }

        /// The artists as "name (albums)".
        fn artists(&self) -> Vec<String> {
            self.reader
                .artists(Range::first(100))
                .unwrap()
                .rows
                .into_iter()
                .map(|row| format!("{} ({})", name(&row.name), row.albums))
                .collect()
        }

        /// The albums as "artist: title".
        fn albums(&self, which: &Albums) -> Vec<String> {
            self.reader
                .albums(which, Range::first(100))
                .unwrap()
                .rows
                .into_iter()
                .map(|row| {
                    format!(
                        "{}: {}",
                        name(&row.artist),
                        row.title.as_deref().unwrap_or("(no album)")
                    )
                })
                .collect()
        }

        /// The titles of an album's tracks.
        fn titles(&self, artist: &str, album: &str) -> Vec<String> {
            self.reader
                .tracks(&key(artist, album), Range::first(100))
                .unwrap()
                .rows
                .into_iter()
                .map(|row| row.title.unwrap_or_default())
                .collect()
        }
    }

    pub fn name(artist: &ArtistName) -> String {
        match artist {
            ArtistName::Named(name) => name.clone(),
            ArtistName::Various => "(various)".to_owned(),
            ArtistName::Unknown => "(unknown)".to_owned(),
        }
    }

    fn key(artist: &str, album: &str) -> AlbumKey {
        AlbumKey {
            artist: artist.to_owned(),
            album: Some(album.to_owned()),
        }
    }

    // nornheim: SOFT-85/AC2
    #[test]
    fn tracks_with_the_same_album_and_album_artist_are_one_album_whatever_their_artists() {
        let library = library(&[
            track(
                "/music/a/1.flac",
                &["by=Gorillaz", "artist=Gorillaz", "album=Demon Days"],
            ),
            track(
                "/music/a/2.flac",
                &[
                    "by=Gorillaz",
                    "artist=Gorillaz feat. De La Soul",
                    "album=Demon Days",
                ],
            ),
        ]);

        assert_eq!(library.albums(&Albums::All), ["Gorillaz: Demon Days"]);
    }

    // nornheim: SOFT-85/AC2
    #[test]
    fn track_without_an_album_artist_is_listed_under_its_artist() {
        let library = library(&[track(
            "/music/a/1.flac",
            &["artist=Low", "album=Things We Lost in the Fire"],
        )]);

        assert_eq!(library.artists(), ["Low (1)"]);
    }

    // nornheim: SOFT-85/AC2
    #[test]
    fn album_in_two_folders_is_one_album() {
        let library = library(&[
            track(
                "/music/cd1/1.flac",
                &["artist=Low", "album=Double Negative"],
            ),
            track(
                "/music/cd2/1.flac",
                &["artist=Low", "album=Double Negative"],
            ),
        ]);

        assert_eq!(library.albums(&Albums::All), ["Low: Double Negative"]);
    }

    // nornheim: SOFT-85/AC3
    #[test]
    fn tracks_in_one_folder_with_one_album_and_different_artists_are_one_album_under_various() {
        let library = library(&[
            track("/music/mix/1.flac", &["artist=Low", "album=Winter Mix"]),
            track("/music/mix/2.flac", &["artist=Mogwai", "album=Winter Mix"]),
        ]);

        assert_eq!(library.albums(&Albums::All), ["(various): Winter Mix"]);
    }

    // nornheim: SOFT-85/AC3
    #[test]
    fn tracks_with_one_album_title_by_different_artists_in_different_folders_are_not_a_compilation()
    {
        let library = library(&[
            track("/music/low/1.flac", &["artist=Low", "album=Live"]),
            track("/music/mogwai/1.flac", &["artist=Mogwai", "album=Live"]),
        ]);

        assert_eq!(library.albums(&Albums::All), ["Low: Live", "Mogwai: Live"]);
    }

    // nornheim: SOFT-85/AC3
    #[test]
    fn album_becomes_a_compilation_when_a_track_by_another_artist_is_added_to_its_folder() {
        let mut library = library(&[track("/music/mix/1.flac", &["artist=Low", "album=Mix"])]);

        library.add(&[track("/music/mix/2.flac", &["artist=Mogwai", "album=Mix"])]);

        assert_eq!(library.artists(), ["(various) (1)"]);
    }

    // nornheim: SOFT-85/AC3
    #[test]
    fn compilation_is_its_one_artists_album_again_when_the_other_artists_track_is_removed() {
        let mut library = library(&[
            track("/music/mix/1.flac", &["artist=Low", "album=Mix"]),
            track("/music/mix/2.flac", &["artist=Mogwai", "album=Mix"]),
        ]);

        library
            .database
            .apply(
                &[Change::Remove(local::item(Path::new("/music/mix/2.flac")))],
                0,
            )
            .unwrap();

        assert_eq!(library.albums(&Albums::All), ["Low: Mix"]);
    }

    // nornheim: SOFT-85/AC4
    #[test]
    fn albums_with_the_same_title_by_different_artists_are_two_albums() {
        let library = library(&[
            track("/music/a/1.flac", &["artist=Weezer", "album=Greatest Hits"]),
            track("/music/b/1.flac", &["artist=Queen", "album=Greatest Hits"]),
        ]);

        assert_eq!(
            library.albums(&Albums::All),
            ["Queen: Greatest Hits", "Weezer: Greatest Hits"]
        );
    }

    // nornheim: SOFT-85/AC5
    #[test]
    fn artists_whose_names_differ_in_case_are_one_in_the_spelling_most_tracks_have() {
        let library = library(&[
            track("/music/a/1.flac", &["artist=Björk", "album=Homogenic"]),
            track("/music/a/2.flac", &["artist=Björk", "album=Homogenic"]),
            track("/music/b/1.flac", &["artist=BJÖRK", "album=Post"]),
        ]);

        assert_eq!(library.artists(), ["Björk (2)"]);
    }

    // nornheim: SOFT-85/AC5
    #[test]
    fn artists_whose_names_differ_in_a_letter_or_its_mark_are_each_an_artist() {
        let library = library(&[
            track("/music/a/1.flac", &["artist=Röyksopp", "album=Senior"]),
            track("/music/b/1.flac", &["artist=Røyksopp", "album=Junior"]),
            track("/music/c/1.flac", &["artist=Royksopp", "album=Melody A.M."]),
        ]);

        assert_eq!(
            library.artists(),
            ["Royksopp (1)", "Röyksopp (1)", "Røyksopp (1)"]
        );
    }

    // nornheim: SOFT-85/AC5
    #[test]
    fn artist_whose_name_begins_with_a_marked_letter_is_in_order_among_those_with_the_plain_one() {
        let library = library(&[
            track("/music/a/1.flac", &["artist=Zoot Woman"]),
            track("/music/b/1.flac", &["artist=Ólafur Arnalds"]),
            track("/music/c/1.flac", &["artist=Nils Frahm"]),
            track("/music/d/1.flac", &["artist=Pan Sonic"]),
        ]);

        assert_eq!(
            library.artists(),
            [
                "Nils Frahm (0)",
                "Ólafur Arnalds (0)",
                "Pan Sonic (0)",
                "Zoot Woman (0)"
            ]
        );
    }

    // nornheim: SOFT-85/AC5
    #[test]
    fn album_titles_that_differ_in_case_are_one_album_in_the_spelling_most_tracks_have() {
        let library = library(&[
            track(
                "/music/a/1.flac",
                &["artist=Low", "album=the great destroyer"],
            ),
            track(
                "/music/a/2.flac",
                &["artist=Low", "album=The Great Destroyer"],
            ),
            track(
                "/music/a/3.flac",
                &["artist=Low", "album=The Great Destroyer"],
            ),
        ]);

        assert_eq!(library.albums(&Albums::All), ["Low: The Great Destroyer"]);
    }

    // nornheim: SOFT-85/AC5
    #[test]
    fn artists_are_in_the_order_of_their_folded_names_with_those_without_a_name_last() {
        let library = library(&[
            track("/music/a/1.flac", &["album=Untagged"]),
            track("/music/b/1.flac", &["artist=Émilie Simon"]),
            track("/music/c/1.flac", &["artist=dEUS"]),
            track("/music/d/1.flac", &["artist=Faust"]),
        ]);

        assert_eq!(
            library.artists(),
            ["dEUS (0)", "Émilie Simon (0)", "Faust (0)", "(unknown) (1)"]
        );
    }

    // nornheim: SOFT-85/AC6
    #[test]
    fn tracks_of_an_album_are_in_the_order_of_disc_then_track_number_then_path() {
        let library = library(&[
            track(
                "/music/a/z.flac",
                &[
                    "artist=Low",
                    "album=X",
                    "title=second disc",
                    "disc=2",
                    "track=1",
                ],
            ),
            track(
                "/music/a/y.flac",
                &["artist=Low", "album=X", "title=two", "disc=1", "track=2"],
            ),
            track(
                "/music/a/x.flac",
                &["artist=Low", "album=X", "title=one", "disc=1", "track=1"],
            ),
            track(
                "/music/a/b.flac",
                &["artist=Low", "album=X", "title=unnumbered b"],
            ),
            track(
                "/music/a/a.flac",
                &["artist=Low", "album=X", "title=unnumbered a"],
            ),
        ]);

        assert_eq!(
            library.titles("low", "x"),
            ["one", "two", "second disc", "unnumbered a", "unnumbered b"]
        );
    }

    // nornheim: SOFT-85/AC6
    #[test]
    fn albums_of_an_artist_are_in_the_order_of_their_dates_then_their_titles() {
        let library = library(&[
            track(
                "/music/a/1.flac",
                &["artist=Low", "album=Trust", "date=2002"],
            ),
            track(
                "/music/b/1.flac",
                &["artist=Low", "album=Secret Name", "date=1999"],
            ),
            track("/music/c/1.flac", &["artist=Low", "album=Bootleg"]),
            track(
                "/music/d/1.flac",
                &["artist=Low", "album=Christmas", "date=1999"],
            ),
            track("/music/e/1.flac", &["artist=Low", "title=A single"]),
        ]);

        assert_eq!(
            library.albums(&Albums::Of("low".into())),
            [
                "Low: Christmas",
                "Low: Secret Name",
                "Low: Trust",
                "Low: Bootleg",
                "Low: (no album)"
            ]
        );
    }

    // nornheim: SOFT-85/AC6
    #[test]
    fn albums_of_an_artist_leave_out_the_albums_of_the_others() {
        let library = library(&[
            track("/music/a/1.flac", &["artist=Low", "album=Trust"]),
            track("/music/b/1.flac", &["artist=Mogwai", "album=Young Team"]),
        ]);

        assert_eq!(
            library.albums(&Albums::Of("mogwai".into())),
            ["Mogwai: Young Team"]
        );
    }

    // nornheim: SOFT-85/AC6
    #[test]
    fn date_of_an_album_is_the_earliest_among_its_tracks() {
        let library = library(&[
            track(
                "/music/a/1.flac",
                &["artist=Low", "album=Trust", "date=2002-09-24"],
            ),
            track(
                "/music/a/2.flac",
                &["artist=Low", "album=Trust", "date=2002"],
            ),
        ]);

        let albums = library
            .reader
            .albums(&Albums::All, Range::first(10))
            .unwrap();

        assert_eq!(albums.rows[0].date.as_deref(), Some("2002"));
    }

    // nornheim: SOFT-85/AC6
    #[test]
    fn genres_are_listed_by_name_with_the_number_of_albums_that_have_a_track_of_them() {
        let library = library(&[
            track(
                "/music/a/1.flac",
                &["artist=Low", "album=Trust", "genre=Slowcore"],
            ),
            track(
                "/music/a/2.flac",
                &["artist=Low", "album=Trust", "genre=slowcore"],
            ),
            track(
                "/music/b/1.flac",
                &["artist=Codeine", "album=Frigid Stars", "genre=Slowcore"],
            ),
            track(
                "/music/c/1.flac",
                &["artist=Can", "album=Tago Mago", "genre=Krautrock"],
            ),
        ]);

        let genres: Vec<(String, u32)> = library
            .reader
            .genres(Range::first(10))
            .unwrap()
            .rows
            .into_iter()
            .map(|row| (row.name, row.albums))
            .collect();

        assert_eq!(
            genres,
            [("Krautrock".to_owned(), 1), ("Slowcore".to_owned(), 2)]
        );
    }

    // nornheim: SOFT-85/AC6
    #[test]
    fn albums_in_a_genre_are_the_albums_with_a_track_of_it() {
        let library = library(&[
            track(
                "/music/a/1.flac",
                &["artist=Low", "album=Trust", "genre=Slowcore"],
            ),
            track("/music/a/2.flac", &["artist=Low", "album=Trust"]),
            track(
                "/music/c/1.flac",
                &["artist=Can", "album=Tago Mago", "genre=Krautrock"],
            ),
        ]);

        assert_eq!(
            library.albums(&Albums::In("slowcore".into())),
            ["Low: Trust"]
        );
    }

    // nornheim: SOFT-85/AC7
    #[test]
    fn range_of_a_view_gives_those_rows_and_the_number_of_rows_there_are() {
        let tracks: Vec<Stored> = (0..10)
            .map(|number| {
                track(
                    &format!("/music/{number}/1.flac"),
                    &[&format!("artist=Artist {number}")],
                )
            })
            .collect();
        let library = library(&tracks);

        let page = library
            .reader
            .artists(Range {
                offset: 4,
                limit: 2,
            })
            .unwrap();

        let names: Vec<String> = page.rows.iter().map(|row| name(&row.name)).collect();
        assert_eq!(
            (names, page.total),
            (vec!["Artist 4".to_owned(), "Artist 5".to_owned()], 10)
        );
    }

    // nornheim: SOFT-85/AC7
    #[test]
    fn range_of_an_albums_tracks_gives_those_tracks_and_how_many_the_album_has() {
        let tracks: Vec<Stored> = (1..=9)
            .map(|number| {
                track(
                    &format!("/music/a/{number}.flac"),
                    &[
                        "artist=Low",
                        "album=X",
                        &format!("title=Track {number}"),
                        &format!("track={number}"),
                    ],
                )
            })
            .collect();
        let library = library(&tracks);

        let page = library
            .reader
            .tracks(
                &key("low", "x"),
                Range {
                    offset: 7,
                    limit: 5,
                },
            )
            .unwrap();

        let titles: Vec<Option<String>> = page.rows.into_iter().map(|row| row.title).collect();
        assert_eq!(
            (titles, page.total),
            (
                vec![Some("Track 8".to_owned()), Some("Track 9".to_owned())],
                9
            )
        );
    }

    // nornheim: SOFT-85/AC8
    #[test]
    fn track_under_no_music_folder_is_in_no_view() {
        let mut library = library(&[]);
        library.add(&[Stored {
            root: None,
            ..track("/elsewhere/1.flac", &["artist=Low", "album=Trust"])
        }]);

        assert_eq!(library.artists(), Vec::<String>::new());
    }

    // nornheim: SOFT-85/AC8
    #[test]
    fn track_that_could_not_be_read_is_in_no_view() {
        let mut library = library(&[]);
        library.add(&[Stored {
            outcome: Err("it cannot be read".into()),
            ..track("/music/a/1.flac", &[])
        }]);

        assert_eq!(library.artists(), Vec::<String>::new());
    }

    // nornheim: SOFT-85/AC8
    #[test]
    fn track_read_before_and_then_taken_into_a_music_folder_is_in_the_views() {
        let mut library = library(&[]);
        let read_before = Stored {
            root: None,
            ..track("/music/a/1.flac", &["artist=Low", "album=Trust"])
        };
        library.add(std::slice::from_ref(&read_before));

        library
            .database
            .apply(&[Change::Adopt(read_before.item, root())], 0)
            .unwrap();

        assert_eq!(library.artists(), ["Low (1)"]);
    }

    // nornheim: SOFT-87/AC2
    #[test]
    fn tracks_of_an_artist_for_playing_are_album_after_album_in_the_order_the_albums_are_shown() {
        let library = library(&[
            track(
                "/music/b/2.flac",
                &["artist=Low", "album=Trust", "date=2002", "track=2"],
            ),
            track(
                "/music/b/1.flac",
                &["artist=Low", "album=Trust", "date=2002", "track=1"],
            ),
            track(
                "/music/a/1.flac",
                &["artist=Low", "album=Secret Name", "date=1999"],
            ),
            track(
                "/music/c/1.flac",
                &["artist=Mogwai", "album=Young Team", "date=1997"],
            ),
        ]);

        let files: Vec<_> = library
            .reader
            .items_of(&TracksOf::Artist("low".into()))
            .unwrap()
            .into_iter()
            .map(|(item, _)| local::file(&item))
            .collect();

        assert_eq!(
            files,
            ["/music/a/1.flac", "/music/b/1.flac", "/music/b/2.flac"].map(std::path::PathBuf::from)
        );
    }

    // nornheim: SOFT-87/AC2
    #[test]
    fn tracks_of_an_album_for_playing_are_that_albums_in_the_order_it_plays() {
        let library = library(&[
            track("/music/b/2.flac", &["artist=Low", "album=Trust", "track=2"]),
            track("/music/b/1.flac", &["artist=Low", "album=Trust", "track=1"]),
            track("/music/a/1.flac", &["artist=Low", "album=Secret Name"]),
        ]);

        let files: Vec<_> = library
            .reader
            .items_of(&TracksOf::Album(key("low", "trust")))
            .unwrap()
            .into_iter()
            .map(|(item, _)| local::file(&item))
            .collect();

        assert_eq!(
            files,
            ["/music/b/1.flac", "/music/b/2.flac"].map(std::path::PathBuf::from)
        );
    }
}
