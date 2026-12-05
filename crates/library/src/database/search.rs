//! Search over the library: what the listener types, found among the
//! tracks, albums and artists, with what they most likely meant first.
//!
//! Design: "Indexed Library Design" in Nornheim Architect, under "Search".
//!
//! What is typed is made plain letters and words, and the full-text index
//! finds the tracks that have every word, a word matching from its
//! beginning. So "royksopp" finds Röyksopp and Røyksopp both.
//!
//! The order is the Library's own and not the index's. A result has a
//! name: a track's title, an album's title, an artist's name.
//!
//! 1. Results with the words as they were typed, letter for letter, come
//!    before those that only match in plain letters: typed "røyksopp",
//!    Røyksopp is before Röyksopp.
//! 2. Then by how the name matches, in steps: it is what was typed; it
//!    begins with it; it has every word as a whole word; it has every word
//!    at the beginning of a word; and, for a track, it lacks some of the
//!    words, which the track has in its artist or its album.
//! 3. Then by the index's weight for the match, by the shorter name, and
//!    by name, so that the order is the same every time.
//!
//! What is typed never becomes part of a statement. It is taken apart into
//! words of letters and digits here, and the words are given as values.

use rusqlite::types::Value;
use rusqlite::{ToSql, params_from_iter};

use super::views::{AlbumKey, AlbumRow, ArtistRow, Page, Range, TrackRow};
use super::{DatabaseError, Reader};
use crate::fold::{fold, plain};
use crate::source::{ContainerId, ItemKey};
use std::time::Duration;

/// The most words of what is typed that are searched for.
pub const WORDS: usize = 8;

/// The most artists a search gives.
pub const ARTISTS: usize = 5;

/// The most albums a search gives.
pub const ALBUMS: usize = 10;

/// Something a search found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hit {
    Artist(ArtistRow),
    Album(AlbumRow),
    Track(TrackRow),
}

/// How well a result matches: whether it has the words as they were typed,
/// and by which step its name matches. The better match is the lesser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    inexact: bool,
    step: u8,
}

/// The words of a text: its runs of letters and digits, which is how the
/// full-text index takes text apart too.
fn words(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(WORDS)
        .map(str::to_owned)
        .collect()
}

/// What was typed, ready to be looked for.
struct Typed {
    /// The words in plain letters.
    plain: Vec<String>,
    /// The words as they were typed, folded.
    folded: Vec<String>,
}

impl Typed {
    /// `None` when nothing that can be looked for was typed.
    fn of(text: &str) -> Option<Self> {
        let typed = Self {
            plain: words(&plain(text)),
            folded: words(&fold(text)),
        };
        (!typed.plain.is_empty()).then_some(typed)
    }

    /// The words with a space between them: what a name is when it is
    /// what was typed.
    fn whole(&self) -> String {
        self.plain.join(" ")
    }

    /// A full-text query for every word, in a column or in any, whole or
    /// from its beginning. The words are letters and digits only, so
    /// nothing in them can be taken for the query's own language.
    fn matching(&self, column: Option<&str>, whole_words: bool) -> String {
        let words: Vec<String> = self
            .plain
            .iter()
            .map(|word| format!("\"{word}\"{}", if whole_words { "" } else { "*" }))
            .collect();
        match column {
            Some(column) => format!("{column} : ({})", words.join(" ")),
            None => words.join(" "),
        }
    }
}

/// Builds a statement's values as it builds its text.
#[derive(Default)]
struct Values(Vec<Value>);

impl Values {
    /// Adds a value and gives the placeholder for it.
    fn add(&mut self, value: impl Into<Value>) -> String {
        self.0.push(value.into());
        format!("?{}", self.0.len())
    }

    /// An expression that is true when every one of `words` is found in
    /// `text` right after `before` and, with `whole`, right before a
    /// space. `text` is an SQL expression for a text with a space at its
    /// beginning, and for whole words at its end too.
    fn every_word(&mut self, text: &str, words: &[String], whole: bool) -> String {
        let found: Vec<String> = words
            .iter()
            .map(|word| {
                let word = self.add(format!(" {word}{}", if whole { " " } else { "" }));
                format!("instr({text}, {word}) > 0")
            })
            .collect();
        format!("({})", found.join(" AND "))
    }
}

fn rank(inexact: bool, step: i64) -> Rank {
    Rank {
        inexact,
        step: u8::try_from(step).unwrap_or(u8::MAX),
    }
}

impl Reader {
    /// The artists whose names have every word typed, the best first.
    fn artists_found(&self, typed: &Typed) -> Result<Vec<(Rank, ArtistRow)>, DatabaseError> {
        let mut values = Values::default();
        let whole = values.add(typed.whole());
        let from_beginning = values.add(typed.matching(Some("listed"), false));
        let whole_words = values.add(typed.matching(Some("listed"), true));
        let as_typed = values.every_word("' ' || tracks.filed_under", &typed.folded, false);
        let limit = values.add(ARTISTS as i64);
        let found: Vec<(String, bool, i64)> = self
            .connection
            .prepare_cached(&format!(
                "SELECT tracks.filed_under, min(NOT {as_typed}) AS inexact,
                    min(CASE WHEN search.listed = {whole} THEN 1
                             WHEN substr(search.listed, 1, length({whole})) = {whole} THEN 2
                             WHEN search.rowid IN
                                (SELECT rowid FROM search WHERE search MATCH {whole_words}) THEN 3
                             ELSE 4 END) AS step
                 FROM search JOIN tracks ON tracks.id = search.rowid
                 WHERE search MATCH {from_beginning}
                 GROUP BY tracks.filed_under
                 ORDER BY inexact, step, length(tracks.filed_sort), tracks.filed_sort,
                    tracks.filed_under
                 LIMIT {limit}"
            ))?
            .query_map(params_from_iter(values.0.iter()), |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        found
            .into_iter()
            .map(|(key, inexact, step)| {
                let albums: u32 = self
                    .connection
                    .prepare_cached(
                        "SELECT count(DISTINCT album_folded) FROM tracks WHERE filed_under = ?1",
                    )?
                    .query_row([&key], |row| row.get(0))?;
                Ok((
                    rank(inexact, step),
                    ArtistRow {
                        name: self.artist_name(&key)?,
                        key,
                        albums,
                    },
                ))
            })
            .collect()
    }

    /// The albums whose titles have every word typed, the best first.
    fn albums_found(&self, typed: &Typed) -> Result<Vec<(Rank, AlbumRow)>, DatabaseError> {
        let mut values = Values::default();
        let whole = values.add(typed.whole());
        let from_beginning = values.add(typed.matching(Some("album"), false));
        let whole_words = values.add(typed.matching(Some("album"), true));
        let as_typed = values.every_word("' ' || tracks.album_folded", &typed.folded, false);
        let limit = values.add(ALBUMS as i64);
        let found: Vec<(String, Option<String>, bool, i64)> = self
            .connection
            .prepare_cached(&format!(
                "SELECT tracks.filed_under, tracks.album_folded,
                    min(NOT {as_typed}) AS inexact,
                    min(CASE WHEN search.album = {whole} THEN 1
                             WHEN substr(search.album, 1, length({whole})) = {whole} THEN 2
                             WHEN search.rowid IN
                                (SELECT rowid FROM search WHERE search MATCH {whole_words}) THEN 3
                             ELSE 4 END) AS step
                 FROM search JOIN tracks ON tracks.id = search.rowid
                 WHERE search MATCH {from_beginning}
                    AND tracks.album_folded IS NOT NULL
                 GROUP BY tracks.filed_under, tracks.album_folded
                 ORDER BY inexact, step, min(length(search.album)), tracks.album_folded,
                    tracks.filed_sort, tracks.filed_under
                 LIMIT {limit}"
            ))?
            .query_map(params_from_iter(values.0.iter()), |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        found
            .into_iter()
            .map(|(artist, album, inexact, step)| {
                // The whole album's date and tracks, not only those of the
                // tracks that were found.
                let key = AlbumKey { artist, album };
                let (date, tracks): (Option<String>, u32) = self
                    .connection
                    .prepare_cached(
                        "SELECT min(date), count(*) FROM tracks
                         WHERE filed_under = ?1 AND album_folded IS ?2",
                    )?
                    .query_row([&key.artist as &dyn ToSql, &key.album], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })?;
                Ok((rank(inexact, step), self.album_row(key, date, tracks)?))
            })
            .collect()
    }

    /// How many tracks have every word typed.
    fn tracks_found(&self, typed: &Typed) -> Result<u64, DatabaseError> {
        let count: i64 = self
            .connection
            .prepare_cached("SELECT count(*) FROM search WHERE search MATCH ?1")?
            .query_row([typed.matching(None, false)], |row| row.get(0))?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// A range of the tracks that have every word typed, the best first.
    fn tracks_ranked(
        &self,
        typed: &Typed,
        range: Range,
    ) -> Result<Vec<(Rank, TrackRow)>, DatabaseError> {
        let mut values = Values::default();
        let whole = values.add(typed.whole());
        let anywhere = values.add(typed.matching(None, false));
        let from_beginning = values.add(typed.matching(Some("title"), false));
        let whole_words = values.add(typed.matching(Some("title"), true));
        let as_typed = values.every_word("words", &typed.folded, false);
        let limit = values.add(i64::from(range.limit));
        let offset = values.add(i64::try_from(range.offset).unwrap_or(i64::MAX));
        // What is found is put in order from the index alone, and the
        // tracks are looked up for the rows that are asked for.
        let found = self
            .connection
            .prepare_cached(&format!(
                "SELECT files.source, files.container, files.item, tracks.subsong,
                    tracks.title, tracks.artist, track_number, disc_number, duration,
                    ranked.inexact, ranked.step
                 FROM (
                    SELECT rowid AS id, NOT {as_typed} AS inexact,
                        CASE WHEN title = {whole} THEN 1
                             WHEN substr(title, 1, length({whole})) = {whole} THEN 2
                             WHEN rowid IN
                                (SELECT rowid FROM search WHERE search MATCH {whole_words}) THEN 3
                             WHEN rowid IN
                                (SELECT rowid FROM search WHERE search MATCH {from_beginning})
                                THEN 4
                             ELSE 5 END AS step,
                        bm25(search, 10.0, 5.0, 3.0, 5.0, 1.0, 5.0) AS weight,
                        length(title) AS length, title
                    FROM search WHERE search MATCH {anywhere}
                    ORDER BY inexact, step, weight, length, title, rowid
                    LIMIT {limit} OFFSET {offset}
                 ) AS ranked
                    JOIN tracks ON tracks.id = ranked.id
                    JOIN files ON files.id = tracks.file
                 ORDER BY ranked.inexact, ranked.step, ranked.weight, ranked.length,
                    ranked.title, ranked.id"
            ))?
            .query_map(params_from_iter(values.0.iter()), |row| {
                Ok((
                    rank(row.get(9)?, row.get(10)?),
                    TrackRow {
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
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(found)
    }

    /// A range of what a search for `text` finds: artists, albums and
    /// tracks as one list. Each kind is together, in its own order of
    /// best first, and the kind whose best result is the best of all
    /// comes first: typed the whole of an album's title that no track has,
    /// the albums are before the tracks.
    pub fn search(&self, text: &str, range: Range) -> Result<Page<Hit>, DatabaseError> {
        let Some(typed) = Typed::of(text) else {
            return Ok(Page {
                rows: Vec::new(),
                total: 0,
            });
        };
        let artists = self.artists_found(&typed)?;
        let albums = self.albums_found(&typed)?;
        let tracks = self.tracks_found(&typed)?;
        // The best of the tracks, with as many as were asked for: most
        // often they are the ones that are wanted.
        let first_tracks = self.tracks_ranked(&typed, Range::first(range.limit.max(1)))?;
        let best_track = first_tracks.first().map(|(rank, _)| *rank);

        // The kinds in the order of their best results; of two that are as
        // good, artists are before albums and albums before tracks.
        let mut kinds: Vec<(Option<Rank>, u8)> = vec![
            (artists.first().map(|(rank, _)| *rank), 0),
            (albums.first().map(|(rank, _)| *rank), 1),
            (best_track, 2),
        ];
        kinds.retain(|(best, _)| best.is_some());
        kinds.sort();

        let total = artists.len() as u64 + albums.len() as u64 + tracks;
        let mut rows = Vec::new();
        // Where in the whole list the kind that is being taken begins.
        let mut begins = 0u64;
        let wanted = range.offset..range.offset.saturating_add(u64::from(range.limit));
        for (_, kind) in kinds {
            let length = match kind {
                0 => artists.len() as u64,
                1 => albums.len() as u64,
                _ => tracks,
            };
            let from = wanted.start.max(begins);
            let to = wanted.end.min(begins + length);
            if from < to {
                let (skip, take) = ((from - begins) as usize, (to - from) as usize);
                match kind {
                    0 => rows.extend(
                        artists
                            .iter()
                            .skip(skip)
                            .take(take)
                            .map(|(_, artist)| Hit::Artist(artist.clone())),
                    ),
                    1 => rows.extend(
                        albums
                            .iter()
                            .skip(skip)
                            .take(take)
                            .map(|(_, album)| Hit::Album(album.clone())),
                    ),
                    _ if skip + take <= first_tracks.len() => rows.extend(
                        first_tracks
                            .iter()
                            .skip(skip)
                            .take(take)
                            .map(|(_, track)| Hit::Track(track.clone())),
                    ),
                    _ => rows.extend(
                        self.tracks_ranked(
                            &typed,
                            Range {
                                offset: skip as u64,
                                limit: take as u32,
                            },
                        )?
                        .into_iter()
                        .map(|(_, track)| Hit::Track(track)),
                    ),
                }
            }
            begins += length;
        }
        Ok(Page { rows, total })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::Change;
    use super::super::views::tests::{Library, library, name, track};
    use super::*;
    use crate::source::local;

    /// What a search finds, each result as its kind and its name.
    fn found(library: &Library, text: &str) -> Vec<String> {
        library
            .reader
            .search(text, Range::first(100))
            .unwrap()
            .rows
            .into_iter()
            .map(|hit| match hit {
                Hit::Artist(artist) => format!("artist: {}", name(&artist.name)),
                Hit::Album(album) => format!("album: {}", album.title.unwrap_or_default()),
                Hit::Track(track) => format!("track: {}", track.title.unwrap_or_default()),
            })
            .collect()
    }

    /// The titles of the tracks a search finds.
    fn tracks_found(library: &Library, text: &str) -> Vec<String> {
        found(library, text)
            .into_iter()
            .filter_map(|hit| hit.strip_prefix("track: ").map(str::to_owned))
            .collect()
    }

    /// Tracks with these titles, each in a folder of its own, by an artist
    /// and on an album that no search in these tests is for.
    fn titled(titles: &[&str]) -> Library {
        let tracks: Vec<_> = titles
            .iter()
            .enumerate()
            .map(|(number, title)| {
                track(
                    &format!("/music/{number}/1.flac"),
                    &[
                        &format!("title={title}"),
                        "artist=Somebody",
                        "album=Something",
                    ],
                )
            })
            .collect();
        library(&tracks)
    }

    fn kind_of_blue() -> Library {
        library(&[
            track(
                "/music/kob/1.flac",
                &[
                    "artist=Miles Davis",
                    "album=Kind of Blue",
                    "title=So What",
                    "track=1",
                ],
            ),
            track(
                "/music/kob/3.flac",
                &[
                    "artist=Miles Davis",
                    "album=Kind of Blue",
                    "title=Blue in Green",
                    "track=3",
                ],
            ),
            track(
                "/music/low/1.flac",
                &["artist=Low", "album=Trust", "title=Candy Girl"],
            ),
        ])
    }

    // nornheim: SOFT-86/AC1
    #[test]
    fn two_words_find_the_tracks_that_have_both_in_any_of_their_names() {
        let library = kind_of_blue();

        assert_eq!(tracks_found(&library, "what davis"), ["So What"]);
    }

    // nornheim: SOFT-86/AC1
    #[test]
    fn track_with_only_one_of_two_words_is_not_found() {
        let library = kind_of_blue();

        assert_eq!(tracks_found(&library, "candy davis"), Vec::<String>::new());
    }

    // nornheim: SOFT-86/AC2
    #[test]
    fn word_is_found_from_its_beginning() {
        let library = kind_of_blue();

        assert_eq!(tracks_found(&library, "dav wh"), ["So What"]);
    }

    // nornheim: SOFT-86/AC2
    #[test]
    fn word_is_not_found_from_its_middle() {
        let library = kind_of_blue();

        assert_eq!(tracks_found(&library, "avis"), Vec::<String>::new());
    }

    // nornheim: SOFT-86/AC3
    #[test]
    fn name_with_marks_is_found_typed_without_them() {
        let library = library(&[track(
            "/music/a/1.flac",
            &["artist=Björk", "album=Homogenic", "title=Jóga"],
        )]);

        assert_eq!(tracks_found(&library, "bjork joga"), ["Jóga"]);
    }

    // nornheim: SOFT-86/AC3
    #[test]
    fn name_without_marks_is_found_typed_with_them() {
        let library = library(&[track(
            "/music/a/1.flac",
            &["artist=Bjork", "album=Homogenic", "title=Joga"],
        )]);

        assert_eq!(tracks_found(&library, "björk jóga"), ["Joga"]);
    }

    // nornheim: SOFT-86/AC3
    #[test]
    fn both_spellings_of_a_name_are_found_typed_in_plain_letters() {
        let library = library(&[
            track("/music/a/1.flac", &["artist=Röyksopp", "title=Eple"]),
            track("/music/b/1.flac", &["artist=Røyksopp", "title=Poor Leno"]),
        ]);

        assert_eq!(
            found(&library, "royksopp")[..2],
            ["artist: Röyksopp", "artist: Røyksopp"]
        );
    }

    // nornheim: SOFT-86/AC3
    #[test]
    fn name_typed_letter_for_letter_is_before_the_names_that_match_in_plain_letters() {
        let library = library(&[
            track("/music/a/1.flac", &["artist=Royksopp", "title=One"]),
            track("/music/b/1.flac", &["artist=Röyksopp", "title=Two"]),
            track("/music/c/1.flac", &["artist=Røyksopp", "title=Three"]),
        ]);

        assert_eq!(
            found(&library, "røyksopp")[..3],
            ["artist: Røyksopp", "artist: Royksopp", "artist: Röyksopp"]
        );
    }

    // nornheim: SOFT-86/AC3
    #[test]
    fn track_with_the_letters_typed_is_before_one_that_matches_in_plain_letters() {
        let library = titled(&["Bla bla", "Blå natt", "Blå"]);

        assert_eq!(
            tracks_found(&library, "blå"),
            ["Blå", "Blå natt", "Bla bla"]
        );
    }

    // nornheim: SOFT-86/AC4
    #[test]
    fn track_whose_title_is_what_was_typed_is_before_one_whose_title_begins_with_it() {
        let library = titled(&["Blue in Green", "Blue"]);

        assert_eq!(tracks_found(&library, "blue"), ["Blue", "Blue in Green"]);
    }

    // nornheim: SOFT-86/AC5
    #[test]
    fn track_whose_title_begins_with_what_was_typed_is_before_one_that_has_it_as_a_later_word() {
        let library = titled(&["Almost Blue", "Blue in Green"]);

        assert_eq!(
            tracks_found(&library, "blue"),
            ["Blue in Green", "Almost Blue"]
        );
    }

    // nornheim: SOFT-86/AC6
    #[test]
    fn track_with_the_word_as_a_whole_word_is_before_one_with_it_as_the_beginning_of_a_word() {
        let library = titled(&["A Bluebird", "Almost Blue"]);

        assert_eq!(
            tracks_found(&library, "blue"),
            ["Almost Blue", "A Bluebird"]
        );
    }

    // nornheim: SOFT-86/AC7
    #[test]
    fn track_with_the_word_in_its_title_is_before_one_with_it_in_its_artist_only() {
        let library = library(&[
            track(
                "/music/a/1.flac",
                &["artist=Blue Mitchell", "title=Fungii Mama"],
            ),
            track(
                "/music/b/1.flac",
                &["artist=Charlie Parker", "title=A Bluebird"],
            ),
        ]);

        assert_eq!(
            tracks_found(&library, "blue"),
            ["A Bluebird", "Fungii Mama"]
        );
    }

    // nornheim: SOFT-86/AC8
    #[test]
    fn tracks_that_match_alike_are_in_the_order_of_their_titles() {
        let library = titled(&["Blue C", "Blue A", "Blue B"]);

        assert_eq!(
            tracks_found(&library, "blue"),
            ["Blue A", "Blue B", "Blue C"]
        );
    }

    // nornheim: SOFT-86/AC9
    #[test]
    fn album_whose_title_is_what_was_typed_is_before_the_tracks_when_no_tracks_title_is() {
        let library = kind_of_blue();

        assert_eq!(
            found(&library, "kind of blue"),
            [
                "album: Kind of Blue",
                "track: Blue in Green",
                "track: So What"
            ]
        );
    }

    // nornheim: SOFT-86/AC9
    #[test]
    fn track_whose_title_is_what_was_typed_is_before_an_album_whose_title_begins_with_it() {
        let library = library(&[track(
            "/music/a/1.flac",
            &["artist=Joni Mitchell", "album=Blue Skies", "title=Blue"],
        )]);

        assert_eq!(
            found(&library, "blue"),
            ["track: Blue", "album: Blue Skies"]
        );
    }

    // nornheim: SOFT-86/AC10
    #[test]
    fn artist_whose_name_has_the_words_is_a_result_of_its_own() {
        let library = kind_of_blue();

        assert_eq!(found(&library, "miles")[0], "artist: Miles Davis");
    }

    // nornheim: SOFT-86/AC10
    #[test]
    fn album_found_is_given_with_all_its_tracks_counted() {
        let library = kind_of_blue();

        let page = library.reader.search("kind of", Range::first(1)).unwrap();

        let Some(Hit::Album(album)) = page.rows.first() else {
            panic!("the first result was not an album");
        };
        assert_eq!(album.tracks, 2);
    }

    // nornheim: SOFT-86/AC11
    #[test]
    fn words_of_the_indexs_own_language_are_looked_for_as_the_words_they_are() {
        let library = titled(&["Blue in Green"]);

        assert_eq!(
            tracks_found(&library, "\"blue* AND (green OR -in:"),
            Vec::<String>::new()
        );
    }

    // nornheim: SOFT-86/AC11
    #[test]
    fn words_typed_between_quotation_marks_and_asterisks_are_found() {
        let library = titled(&["Blue in Green"]);

        assert_eq!(
            tracks_found(&library, "\"blue*\" (green)"),
            ["Blue in Green"]
        );
    }

    // nornheim: SOFT-86/AC11
    #[test]
    fn text_with_nothing_to_look_for_finds_nothing() {
        let library = titled(&["Blue in Green"]);

        assert_eq!(found(&library, " \"* - "), Vec::<String>::new());
    }

    // nornheim: SOFT-86/AC12
    #[test]
    fn track_stored_anew_is_found_by_its_new_title() {
        let mut library = titled(&["Before"]);

        library.add(&[track(
            "/music/0/1.flac",
            &["title=After", "artist=Somebody"],
        )]);

        assert_eq!(tracks_found(&library, "after"), ["After"]);
    }

    // nornheim: SOFT-86/AC12
    #[test]
    fn track_stored_anew_is_no_longer_found_by_its_old_title() {
        let mut library = titled(&["Before"]);

        library.add(&[track(
            "/music/0/1.flac",
            &["title=After", "artist=Somebody"],
        )]);

        assert_eq!(tracks_found(&library, "before"), Vec::<String>::new());
    }

    // nornheim: SOFT-86/AC12
    #[test]
    fn track_removed_is_no_longer_found() {
        let mut library = titled(&["Blue"]);

        library
            .database
            .apply(
                &[Change::Remove(local::item(Path::new("/music/0/1.flac")))],
                0,
            )
            .unwrap();

        assert_eq!(found(&library, "blue"), Vec::<String>::new());
    }

    // nornheim: SOFT-86/AC12
    #[test]
    fn track_under_no_music_folder_is_not_found() {
        let mut library = library(&[]);

        library.add(&[super::super::Stored {
            root: None,
            ..track("/elsewhere/1.flac", &["title=Blue"])
        }]);

        assert_eq!(found(&library, "blue"), Vec::<String>::new());
    }

    // nornheim: SOFT-86/AC13
    #[test]
    fn search_index_that_has_lost_its_rows_finds_every_track_once_it_is_mended() {
        let mut library = titled(&["Blue", "Green"]);
        library
            .database
            .connection
            .execute("DELETE FROM search", [])
            .unwrap();

        library.database.mend_search().unwrap();

        assert_eq!(
            [
                tracks_found(&library, "blue"),
                tracks_found(&library, "green")
            ],
            [vec!["Blue".to_owned()], vec!["Green".to_owned()]]
        );
    }

    // nornheim: SOFT-86/AC10
    #[test]
    fn range_of_what_is_found_goes_across_the_kinds_and_counts_them_all() {
        let library = kind_of_blue();

        let page = library
            .reader
            .search(
                "kind of blue",
                Range {
                    offset: 1,
                    limit: 1,
                },
            )
            .unwrap();

        let titles: Vec<_> = page
            .rows
            .iter()
            .map(|hit| match hit {
                Hit::Track(track) => track.title.clone().unwrap_or_default(),
                _ => "not a track".to_owned(),
            })
            .collect();
        assert_eq!((titles, page.total), (vec!["Blue in Green".to_owned()], 3));
    }

    /// Measures what the design asks to have measured: a search on a
    /// library of a hundred thousand tracks.
    ///
    /// ```text
    /// cargo test --release -p softaux-library --lib measured -- --ignored --nocapture
    /// ```
    // nornheim: SOFT-86/AC14
    #[test]
    #[ignore = "a measurement: it takes a while and prints what it finds"]
    fn search_of_a_hundred_thousand_tracks_is_measured() {
        use std::time::Instant;
        const WORDS: [&str; 24] = [
            "blue", "green", "night", "river", "stone", "light", "winter", "summer", "heart",
            "ghost", "paper", "silver", "morning", "shadow", "ocean", "fire", "glass", "wild",
            "quiet", "golden", "storm", "garden", "electric", "røyk",
        ];
        let word = |number: usize| WORDS[number % WORDS.len()];
        let mut library = library(&[]);
        let filled = Instant::now();
        for album in 0..10_000 {
            let tracks: Vec<_> = (0..10)
                .map(|number| {
                    let seed = album * 10 + number;
                    track(
                        &format!("/music/{album}/{number}.flac"),
                        &[
                            &format!(
                                "artist={} {} {}",
                                word(album / 7),
                                word(album / 3),
                                album / 10
                            ),
                            &format!("album={} {} {album}", word(album), word(album / 5)),
                            &format!(
                                "title={} {} {}",
                                word(seed),
                                word(seed / 11),
                                word(seed / 13)
                            ),
                            &format!("track={}", number + 1),
                            "genre=Measured",
                        ],
                    )
                })
                .collect();
            library.add(&tracks);
        }
        println!("100 000 tracks stored in {:.1?}", filled.elapsed());
        for text in [
            "b",
            "blue",
            "blue gr",
            "røyk",
            "royk night",
            "silver morning 42",
            "zzz",
        ] {
            let started = Instant::now();
            let page = library.reader.search(text, Range::first(100)).unwrap();
            println!(
                "{text:>20}: {:>6} found, the first hundred in {:.1?}",
                page.total,
                started.elapsed()
            );
        }
        for (what, started, rows) in [
            ("artists", Instant::now(), {
                library.reader.artists(Range::first(100)).unwrap().total
            }),
            ("all albums", Instant::now(), {
                library
                    .reader
                    .albums(&super::super::views::Albums::All, Range::first(100))
                    .unwrap()
                    .total
            }),
        ] {
            println!(
                "{what:>20}: {rows:>6} rows, the first hundred in {:.1?}",
                started.elapsed()
            );
        }
    }
}
