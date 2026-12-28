//! What the player has measured of the tracks: how loud each is, kept so
//! that a track without ReplayGain tags can be played at the level of the
//! others.
//!
//! Design: "Loudness Measurement Design" in Nornheim Architect.
//!
//! Which tracks are measured follows from the decision that tags win where
//! a file has them. A track is measured when it has no track adjustment
//! among its tags. So is a tagged track of an album in which some track
//! has no album adjustment: that album's loudness has to come from
//! measurements, of all its tracks.

use rusqlite::{OptionalExtension, Transaction, params};
use softaux_loudness::Counts;

use super::{DatabaseError, Reader};
use crate::source::{ContainerId, ItemKey, Stamp};

/// A piece of an item that is to be measured, with the item's stamp as the
/// database has it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Piece {
    pub item: ItemKey,
    pub subsong: u32,
    pub stamp: Stamp,
}

/// What was measured of a piece of an item.
#[derive(Debug, Clone, PartialEq)]
pub struct Measured {
    /// Integrated loudness in LUFS. `None` for a piece that is silent
    /// throughout, or too short to have one.
    pub loudness: Option<f64>,
    /// The largest sample, as a part of full scale.
    pub peak: f32,
    /// How many of its blocks are at each loudness.
    pub counts: Counts,
}

/// What measuring a piece of an item came to, and which version of the
/// measuring it was.
#[derive(Debug, Clone, PartialEq)]
pub struct Measuring {
    pub method: u32,
    /// `None` for a piece that could not be decoded to its end.
    pub measured: Option<Measured>,
}

/// An album's loudness and peak, worked out from its tracks'.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlbumMeasured {
    /// `None` for an album that is silent throughout.
    pub loudness: Option<f64>,
    pub peak: f32,
}

/// How far measuring has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    /// Tracks of the library that have been measured, or tried.
    pub measured: u64,
    /// Tracks of the library that are to be measured, those included.
    pub of: u64,
}

/// Whether the track `tracks` is one that is measured: see the module's
/// description.
const TO_BE_MEASURED: &str = "tracks.failure IS NULL AND (
    tracks.track_gain IS NULL
    OR (tracks.filed_under IS NOT NULL AND tracks.album_folded IS NOT NULL AND EXISTS (
        SELECT 1 FROM tracks AS others
        WHERE others.filed_under = tracks.filed_under
          AND others.album_folded = tracks.album_folded
          AND others.album_gain IS NULL))
)";

/// Whether the track `tracks` has a row of this version of the measuring,
/// which is the statement's first parameter.
const MEASURED: &str = "EXISTS (
    SELECT 1 FROM measurements
    WHERE measurements.file = tracks.file AND measurements.subsong = tracks.subsong
      AND measurements.method = ?1)";

/// Writes what measuring a piece came to, over what was kept of it before.
/// An item that is no longer known, or has been found changed since it was
/// given out for measuring, is left alone: what was measured is of an item
/// that is no more.
pub(super) fn store(
    transaction: &Transaction<'_>,
    piece: &Piece,
    measuring: &Measuring,
) -> rusqlite::Result<()> {
    let item = &piece.item;
    let measured = measuring.measured.as_ref();
    transaction
        .prepare_cached(
            "INSERT OR REPLACE INTO measurements
                (file, subsong, method, failed, loudness, peak, blocks)
             SELECT id, ?4, ?5, ?6, ?7, ?8, ?9 FROM files
             WHERE source = ?1 AND container = ?2 AND item = ?3 AND stamp = ?10",
        )?
        .execute(params![
            item.source,
            item.container.0,
            item.item,
            piece.subsong,
            measuring.method,
            measured.is_none(),
            measured.and_then(|measured| measured.loudness),
            measured.map(|measured| f64::from(measured.peak)),
            measured.map(|measured| measured.counts.pack()),
            piece.stamp.0,
        ])?;
    Ok(())
}

impl Reader {
    /// What measuring a piece of an item came to. `None` when it has not
    /// been measured since the item was last found changed.
    pub fn measuring(
        &self,
        item: &ItemKey,
        subsong: u32,
    ) -> Result<Option<Measuring>, DatabaseError> {
        let row = self
            .connection
            .prepare_cached(
                "SELECT method, failed, loudness, peak, blocks
                 FROM measurements JOIN files ON files.id = measurements.file
                 WHERE files.source = ?1 AND files.container = ?2 AND files.item = ?3
                   AND measurements.subsong = ?4",
            )?
            .query_row(
                params![item.source, item.container.0, item.item, subsong],
                |row| {
                    Ok((
                        row.get::<_, u32>(0)?,
                        row.get::<_, bool>(1)?,
                        row.get::<_, Option<f64>>(2)?,
                        row.get::<_, Option<f64>>(3)?,
                        row.get::<_, Option<Vec<u8>>>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((method, failed, loudness, peak, blocks)) = row else {
            return Ok(None);
        };
        let measured = match (failed, peak, blocks) {
            (false, Some(peak), Some(blocks)) => Some(Measured {
                loudness,
                peak: peak as f32,
                counts: unpacked(&blocks)?,
            }),
            _ => None,
        };
        Ok(Some(Measuring { method, measured }))
    }

    /// The pieces that are to be measured by this version of the measuring
    /// and have not been, `most` of them at most, in the order they are to
    /// be taken in: those of `first` that are, as they are given, and then
    /// those of the library, the files that came to it last before the
    /// others.
    pub fn to_measure(
        &self,
        method: u32,
        first: &[(ItemKey, u32)],
        most: usize,
    ) -> Result<Vec<Piece>, DatabaseError> {
        let mut pieces = Vec::new();
        let mut asked = self.connection.prepare_cached(&format!(
            "SELECT files.stamp FROM tracks JOIN files ON files.id = tracks.file
             WHERE files.source = ?2 AND files.container = ?3 AND files.item = ?4
               AND tracks.subsong = ?5 AND {TO_BE_MEASURED} AND NOT {MEASURED}"
        ))?;
        for (item, subsong) in first {
            if pieces.len() == most {
                return Ok(pieces);
            }
            let stamp = asked
                .query_row(
                    params![method, item.source, item.container.0, item.item, subsong],
                    |row| Ok(Stamp(row.get(0)?)),
                )
                .optional()?;
            if let Some(stamp) = stamp {
                let piece = Piece {
                    item: item.clone(),
                    subsong: *subsong,
                    stamp,
                };
                if !pieces.contains(&piece) {
                    pieces.push(piece);
                }
            }
        }
        let limit = i64::try_from(most).unwrap_or(i64::MAX);
        let rows = self
            .connection
            .prepare_cached(&format!(
                "SELECT files.source, files.container, files.item, tracks.subsong, files.stamp
                 FROM files JOIN tracks ON tracks.file = files.id
                 WHERE tracks.filed_under IS NOT NULL
                   AND {TO_BE_MEASURED} AND NOT {MEASURED}
                 ORDER BY files.id DESC, tracks.subsong
                 LIMIT ?2"
            ))?
            .query_map(params![method, limit], |row| {
                Ok(Piece {
                    item: ItemKey {
                        source: row.get(0)?,
                        container: ContainerId(row.get(1)?),
                        item: row.get(2)?,
                    },
                    subsong: row.get(3)?,
                    stamp: Stamp(row.get(4)?),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for piece in rows {
            if pieces.len() == most {
                break;
            }
            if !pieces.contains(&piece) {
                pieces.push(piece);
            }
        }
        Ok(pieces)
    }

    /// How many of the library's tracks are to be measured, and how many
    /// of those have been.
    pub fn measuring_progress(&self, method: u32) -> Result<Progress, DatabaseError> {
        let (of, measured) = self
            .connection
            .prepare_cached(&format!(
                "SELECT count(*), coalesce(sum({MEASURED}), 0) FROM tracks
                 WHERE tracks.filed_under IS NOT NULL AND {TO_BE_MEASURED}"
            ))?
            .query_row([method], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })?;
        Ok(Progress {
            measured: u64::try_from(measured).unwrap_or(0),
            of: u64::try_from(of).unwrap_or(0),
        })
    }

    /// The loudness and peak of the album a piece is on, from what was
    /// measured of the album's tracks by this version of the measuring.
    /// `None` until every one of them has been measured, for an album whose
    /// tracks all have an album adjustment among their tags, which then
    /// wins, and for a piece that is on no album of the library.
    pub fn album_measured(
        &self,
        method: u32,
        item: &ItemKey,
        subsong: u32,
    ) -> Result<Option<AlbumMeasured>, DatabaseError> {
        let album = self
            .connection
            .prepare_cached(
                "SELECT tracks.filed_under, tracks.album_folded
                 FROM tracks JOIN files ON files.id = tracks.file
                 WHERE files.source = ?1 AND files.container = ?2 AND files.item = ?3
                   AND tracks.subsong = ?4",
            )?
            .query_row(
                params![item.source, item.container.0, item.item, subsong],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                    ))
                },
            )
            .optional()?;
        let Some((Some(filed_under), Some(album))) = album else {
            return Ok(None);
        };
        // A track of the album without a row that holds a measurement has
        // NULL here, which is what says the album is not whole yet.
        let tracks = self
            .connection
            .prepare_cached(
                "SELECT measurements.peak, measurements.blocks, tracks.album_gain IS NOT NULL
                 FROM tracks LEFT JOIN measurements
                    ON measurements.file = tracks.file
                   AND measurements.subsong = tracks.subsong
                   AND measurements.method = ?3 AND measurements.failed = 0
                 WHERE tracks.filed_under = ?1 AND tracks.album_folded = ?2",
            )?
            .query_map(params![filed_under, album, method], |row| {
                Ok((
                    row.get::<_, Option<f64>>(0)?,
                    row.get::<_, Option<Vec<u8>>>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if tracks.iter().all(|(_, _, tagged)| *tagged) {
            return Ok(None);
        }
        let mut measured = Vec::with_capacity(tracks.len());
        for (peak, blocks, _) in tracks {
            let (Some(peak), Some(blocks)) = (peak, blocks) else {
                return Ok(None);
            };
            measured.push((unpacked(&blocks)?, peak as f32));
        }
        let album = softaux_loudness::album(measured.iter().map(|(counts, peak)| (counts, *peak)));
        Ok(Some(AlbumMeasured {
            loudness: album.loudness,
            peak: album.peak,
        }))
    }
}

fn unpacked(blocks: &[u8]) -> Result<Counts, DatabaseError> {
    Counts::unpack(blocks).map_err(|error| DatabaseError::Sqlite(error.to_string()))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use rusqlite::Connection;
    use softaux_loudness::Meter;

    use super::super::tests::{item, place, read, stamp, store};
    use super::super::{Change, Database, LAYOUT_VERSION, Opened, RootKey, Stored};
    use super::*;
    use crate::source::{Stamp, local};

    const METHOD: u32 = 1;
    const FOLDER: &str = "/music/album";

    /// What measuring four seconds of a tone at this level, in decibels
    /// below full scale, comes to.
    fn tone(level: f64) -> Measured {
        let peak = 10_f64.powf(level / 20.0);
        let audio: Vec<f32> = (0..48_000 * 4)
            .map(|frame| (peak * (f64::from(frame) * 0.13).sin()) as f32)
            .collect();
        let mut meter = Meter::new(48_000, 1);
        meter.push(&audio);
        let measurement = meter.finish();
        Measured {
            loudness: measurement.loudness,
            peak: measurement.peak,
            counts: measurement.counts,
        }
    }

    fn done(measured: Measured) -> Measuring {
        Measuring {
            method: METHOD,
            measured: Some(measured),
        }
    }

    const FAILED: Measuring = Measuring {
        method: METHOD,
        measured: None,
    };

    /// The music folder the tracks of these tests are in.
    fn root() -> RootKey {
        let key = item(&format!("{FOLDER}/any.flac"));
        RootKey {
            source: key.source,
            container: key.container,
        }
    }

    /// A track of the library with no ReplayGain tags, on the album
    /// "Homogenic".
    fn untagged(name: &str) -> Stored {
        let mut record = read(&format!("{FOLDER}/{name}"));
        record.root = Some(root());
        if let Ok(metadata) = &mut record.outcome {
            metadata.replay_gain = Default::default();
        }
        record
    }

    /// A track of the library with every ReplayGain tag, on the same album.
    fn tagged(name: &str) -> Stored {
        let mut record = read(&format!("{FOLDER}/{name}"));
        record.root = Some(root());
        record
    }

    /// A database with these tracks in its library, and a reader of it.
    fn library(tracks: &[Stored]) -> (tempfile::TempDir, Database, Reader) {
        let (folder, path) = place();
        let (mut database, _) = Database::open(&path).unwrap();
        database
            .apply(&[Change::Roots(vec![root()])], 1000)
            .unwrap();
        store(&mut database, tracks);
        let reader = Reader::open(&path).unwrap();
        (folder, database, reader)
    }

    fn measure(database: &mut Database, name: &str, measuring: Measuring) {
        database
            .apply(&[Change::Measured(piece(name), measuring)], 1000)
            .unwrap();
    }

    /// The file of this name in the folder, as the tests' tracks are read.
    fn piece(name: &str) -> Piece {
        Piece {
            item: item(&format!("{FOLDER}/{name}")),
            subsong: 0,
            stamp: stamp(),
        }
    }

    /// The names of the files that are listed for measuring, in order.
    fn listed(reader: &Reader, first: &[&str], most: usize) -> Vec<String> {
        let first: Vec<_> = first
            .iter()
            .map(|name| (item(&format!("{FOLDER}/{name}")), 0))
            .collect();
        reader
            .to_measure(METHOD, &first, most)
            .unwrap()
            .into_iter()
            .map(|piece| {
                local::file(&piece.item)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    // nornheim: SOFT-106/AC1
    #[test]
    fn measurement_stored_is_read_back_as_it_was_written() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac")]);
        let measuring = done(tone(-20.0));

        measure(&mut database, "a.flac", measuring.clone());

        assert_eq!(
            reader.measuring(&item(&format!("{FOLDER}/a.flac")), 0),
            Ok(Some(measuring))
        );
    }

    // nornheim: SOFT-106/AC1
    #[test]
    fn measurement_of_a_silent_piece_is_read_back_with_no_loudness() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac")]);
        let silent = done(Measured {
            loudness: None,
            peak: 0.0,
            counts: Counts::default(),
        });

        measure(&mut database, "a.flac", silent.clone());

        assert_eq!(
            reader.measuring(&item(&format!("{FOLDER}/a.flac")), 0),
            Ok(Some(silent))
        );
    }

    // nornheim: SOFT-106/AC1
    #[test]
    fn piece_that_was_never_measured_is_read_back_as_none() {
        let (_folder, _database, reader) = library(&[untagged("a.flac")]);

        assert_eq!(
            reader.measuring(&item(&format!("{FOLDER}/a.flac")), 0),
            Ok(None)
        );
    }

    // nornheim: SOFT-106/AC2
    #[test]
    fn measurement_goes_when_its_file_is_removed() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac")]);
        let key = item(&format!("{FOLDER}/a.flac"));
        measure(&mut database, "a.flac", done(tone(-20.0)));

        database
            .apply(&[Change::Remove(key.clone())], 1000)
            .unwrap();
        // The file comes back as it was: nothing was kept of it meanwhile.
        store(&mut database, &[untagged("a.flac")]);

        assert_eq!(reader.measuring(&key, 0), Ok(None));
    }

    // nornheim: SOFT-106/AC2
    #[test]
    fn measurement_of_a_file_found_changed_is_dropped() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac")]);
        measure(&mut database, "a.flac", done(tone(-20.0)));

        let mut changed = untagged("a.flac");
        changed.stamp = Stamp(b"as it is now".to_vec());
        store(&mut database, &[changed]);

        assert_eq!(
            reader.measuring(&item(&format!("{FOLDER}/a.flac")), 0),
            Ok(None)
        );
    }

    // nornheim: SOFT-106/AC2
    #[test]
    fn measurement_is_kept_when_its_file_is_read_again_unchanged() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac")]);
        let measuring = done(tone(-20.0));
        measure(&mut database, "a.flac", measuring.clone());

        store(&mut database, &[untagged("a.flac")]);

        assert_eq!(
            reader.measuring(&item(&format!("{FOLDER}/a.flac")), 0),
            Ok(Some(measuring))
        );
    }

    // nornheim: SOFT-106/AC2
    #[test]
    fn file_found_changed_while_it_was_measured_is_still_to_be_measured_as_it_is_now() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac")]);
        let mut changed = untagged("a.flac");
        changed.stamp = Stamp(b"as it is now".to_vec());
        store(&mut database, &[changed]);

        // What was measured is of the file as it was before.
        measure(&mut database, "a.flac", done(tone(-20.0)));

        assert_eq!(
            reader.to_measure(METHOD, &[], 10),
            Ok(vec![Piece {
                stamp: Stamp(b"as it is now".to_vec()),
                ..piece("a.flac")
            }])
        );
    }

    // nornheim: SOFT-106/AC3
    #[test]
    fn piece_that_could_not_be_decoded_is_read_back_as_tried_with_nothing_measured() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac")]);

        measure(&mut database, "a.flac", FAILED);

        assert_eq!(
            reader.measuring(&item(&format!("{FOLDER}/a.flac")), 0),
            Ok(Some(FAILED))
        );
    }

    // nornheim: SOFT-106/AC3
    #[test]
    fn piece_that_could_not_be_decoded_is_left_out_of_what_is_to_be_measured() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac"), untagged("b.flac")]);

        measure(&mut database, "a.flac", FAILED);

        assert_eq!(listed(&reader, &[], 10), ["b.flac"]);
    }

    // nornheim: SOFT-106/AC3
    #[test]
    fn piece_that_could_not_be_decoded_is_to_be_measured_again_once_its_file_has_changed() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac")]);
        measure(&mut database, "a.flac", FAILED);

        let mut changed = untagged("a.flac");
        changed.stamp = Stamp(b"as it is now".to_vec());
        store(&mut database, &[changed]);

        assert_eq!(listed(&reader, &[], 10), ["a.flac"]);
    }

    /// Makes a database as layout 6 had it, holding one track: the tables
    /// of this layout without the one layout 7 added.
    fn of_layout_6(path: &Path) {
        let (mut database, _) = Database::open(path).unwrap();
        database
            .apply(&[Change::Roots(vec![root()])], 1000)
            .unwrap();
        store(&mut database, &[tagged("a.flac")]);
        drop(database);
        let connection = Connection::open(path).unwrap();
        connection
            .execute_batch("DROP TABLE measurements; PRAGMA user_version = 6;")
            .unwrap();
    }

    // nornheim: SOFT-106/AC4
    #[test]
    fn database_of_layout_6_is_opened_as_the_one_that_was_there() {
        let (_folder, path) = place();
        of_layout_6(&path);

        let (_database, opened) = Database::open(&path).unwrap();

        assert_eq!(opened, Opened::Existing);
    }

    // nornheim: SOFT-106/AC4
    #[test]
    fn database_of_layout_6_has_the_layout_of_this_version_once_opened() {
        let (_folder, path) = place();
        of_layout_6(&path);

        let _database = Database::open(&path).unwrap();

        assert_eq!(
            Reader::open(&path).unwrap().layout_version(),
            Ok(LAYOUT_VERSION)
        );
    }

    // nornheim: SOFT-106/AC4
    #[test]
    fn database_of_layout_6_keeps_its_tracks_when_opened() {
        let (_folder, path) = place();
        of_layout_6(&path);

        let _database = Database::open(&path).unwrap();

        let key = item(&format!("{FOLDER}/a.flac"));
        assert_eq!(
            Reader::open(&path).unwrap().stored(&key, 0),
            Ok(Some(tagged("a.flac")))
        );
    }

    // nornheim: SOFT-106/AC4
    #[test]
    fn database_of_layout_6_keeps_its_search_index_when_opened() {
        let (_folder, path) = place();
        of_layout_6(&path);

        let _database = Database::open(&path).unwrap();

        let found: i64 = Connection::open(&path)
            .unwrap()
            .query_row(
                "SELECT count(*) FROM search WHERE search MATCH 'homogenic'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(found, 1);
    }

    // nornheim: SOFT-106/AC4
    #[test]
    fn database_of_layout_6_takes_measurements_once_opened() {
        let (_folder, path) = place();
        of_layout_6(&path);
        let (mut database, _) = Database::open(&path).unwrap();
        let measuring = done(tone(-20.0));

        measure(&mut database, "a.flac", measuring.clone());

        let key = item(&format!("{FOLDER}/a.flac"));
        assert_eq!(
            Reader::open(&path).unwrap().measuring(&key, 0),
            Ok(Some(measuring))
        );
    }

    // nornheim: SOFT-106/AC5
    #[test]
    fn database_of_a_layout_before_6_is_set_aside_for_its_layout() {
        let (_folder, path) = place();
        super::super::tests::with_layout(&path, 5);

        let (_database, opened) = Database::open(&path).unwrap();

        assert!(
            matches!(
                &opened,
                Opened::Remade {
                    why: super::super::Unreadable::Layout { found: 5 },
                    ..
                }
            ),
            "opening it found {opened:?}"
        );
    }

    // nornheim: SOFT-106/AC6
    #[test]
    fn files_that_came_to_the_library_last_are_listed_for_measuring_first() {
        let (_folder, _database, reader) =
            library(&[untagged("a.flac"), untagged("b.flac"), untagged("c.flac")]);

        assert_eq!(listed(&reader, &[], 10), ["c.flac", "b.flac", "a.flac"]);
    }

    // nornheim: SOFT-106/AC6
    #[test]
    fn pieces_given_are_listed_for_measuring_before_the_rest_and_as_they_were_given() {
        let (_folder, _database, reader) =
            library(&[untagged("a.flac"), untagged("b.flac"), untagged("c.flac")]);

        assert_eq!(
            listed(&reader, &["a.flac", "b.flac"], 10),
            ["a.flac", "b.flac", "c.flac"]
        );
    }

    // nornheim: SOFT-106/AC6
    #[test]
    fn no_more_pieces_are_listed_for_measuring_than_were_asked_for() {
        let (_folder, _database, reader) =
            library(&[untagged("a.flac"), untagged("b.flac"), untagged("c.flac")]);

        assert_eq!(listed(&reader, &["a.flac"], 2), ["a.flac", "c.flac"]);
    }

    // nornheim: SOFT-106/AC6
    #[test]
    fn piece_that_has_been_measured_is_left_out_of_what_is_to_be_measured() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac"), untagged("b.flac")]);

        measure(&mut database, "b.flac", done(tone(-20.0)));

        assert_eq!(listed(&reader, &["b.flac"], 10), ["a.flac"]);
    }

    // nornheim: SOFT-106/AC6
    #[test]
    fn piece_measured_by_another_version_of_the_measuring_is_to_be_measured_again() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac")]);

        measure(
            &mut database,
            "a.flac",
            Measuring {
                method: METHOD + 1,
                measured: Some(tone(-20.0)),
            },
        );

        assert_eq!(listed(&reader, &[], 10), ["a.flac"]);
    }

    // nornheim: SOFT-106/AC6
    #[test]
    fn piece_given_that_is_under_no_music_folder_is_listed_for_measuring() {
        let (_folder, mut database, reader) = library(&[]);
        let mut elsewhere = read("/downloads/a.flac");
        if let Ok(metadata) = &mut elsewhere.outcome {
            metadata.replay_gain = Default::default();
        }
        store(&mut database, &[elsewhere]);
        let key = item("/downloads/a.flac");

        assert_eq!(
            reader.to_measure(METHOD, &[(key.clone(), 0)], 10),
            Ok(vec![Piece {
                item: key,
                subsong: 0,
                stamp: stamp()
            }])
        );
    }

    // nornheim: SOFT-107/AC8
    #[test]
    fn track_whose_album_has_every_tag_is_not_to_be_measured() {
        let (_folder, _database, reader) = library(&[tagged("a.flac"), tagged("b.flac")]);

        assert_eq!(listed(&reader, &["a.flac"], 10), [] as [&str; 0]);
    }

    // nornheim: SOFT-107/AC8
    #[test]
    fn tagged_track_of_an_album_in_which_another_has_no_album_adjustment_is_to_be_measured() {
        let (_folder, _database, reader) = library(&[tagged("a.flac"), untagged("b.flac")]);

        assert_eq!(listed(&reader, &[], 10), ["b.flac", "a.flac"]);
    }

    // nornheim: SOFT-107/AC8
    #[test]
    fn track_that_could_not_be_read_is_not_to_be_measured() {
        let mut unreadable = untagged("a.flac");
        unreadable.outcome = Err("no decoder took it".into());
        let (_folder, _database, reader) = library(&[unreadable]);

        assert_eq!(listed(&reader, &["a.flac"], 10), [] as [&str; 0]);
    }

    // nornheim: SOFT-106/AC7
    #[test]
    fn progress_counts_the_librarys_tracks_to_be_measured_and_those_measured_or_tried() {
        let (_folder, mut database, reader) = library(&[
            untagged("a.flac"),
            untagged("b.flac"),
            untagged("c.flac"),
            untagged("d.flac"),
        ]);
        measure(&mut database, "a.flac", done(tone(-20.0)));
        measure(&mut database, "b.flac", FAILED);

        assert_eq!(
            reader.measuring_progress(METHOD),
            Ok(Progress { measured: 2, of: 4 })
        );
    }

    // nornheim: SOFT-106/AC7
    #[test]
    fn progress_leaves_out_the_tracks_that_play_by_their_tags() {
        let (_folder, _database, reader) = library(&[tagged("a.flac"), tagged("b.flac")]);

        assert_eq!(
            reader.measuring_progress(METHOD),
            Ok(Progress { measured: 0, of: 0 })
        );
    }

    // nornheim: SOFT-106
    #[test]
    fn album_whose_tracks_are_all_measured_has_the_loudness_of_their_counts_together() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac"), untagged("b.flac")]);
        let (loud, quiet) = (tone(-10.0), tone(-16.0));
        let expected =
            softaux_loudness::album([(&loud.counts, loud.peak), (&quiet.counts, quiet.peak)]);
        measure(&mut database, "a.flac", done(loud));
        measure(&mut database, "b.flac", done(quiet));

        let album = reader.album_measured(METHOD, &item(&format!("{FOLDER}/b.flac")), 0);

        assert_eq!(
            album,
            Ok(Some(AlbumMeasured {
                loudness: expected.loudness,
                peak: expected.peak
            }))
        );
    }

    // nornheim: SOFT-108/AC2
    #[test]
    fn album_whose_tracks_all_have_the_tag_for_it_has_no_measured_loudness() {
        // Without an adjustment of its own the track is measured, but its
        // album has one.
        let mut track = tagged("a.flac");
        if let Ok(metadata) = &mut track.outcome {
            metadata.replay_gain.track_gain = None;
        }
        let (_folder, mut database, reader) = library(&[track]);
        measure(&mut database, "a.flac", done(tone(-10.0)));

        let album = reader.album_measured(METHOD, &piece("a.flac").item, 0);

        assert_eq!(album, Ok(None));
    }

    // nornheim: SOFT-106
    #[test]
    fn album_with_a_track_not_yet_measured_has_no_loudness_of_its_own() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac"), untagged("b.flac")]);
        measure(&mut database, "a.flac", done(tone(-10.0)));

        let album = reader.album_measured(METHOD, &item(&format!("{FOLDER}/a.flac")), 0);

        assert_eq!(album, Ok(None));
    }

    // nornheim: SOFT-106
    #[test]
    fn album_with_a_track_that_could_not_be_decoded_has_no_loudness_of_its_own() {
        let (_folder, mut database, reader) = library(&[untagged("a.flac"), untagged("b.flac")]);
        measure(&mut database, "a.flac", done(tone(-10.0)));
        measure(&mut database, "b.flac", FAILED);

        let album = reader.album_measured(METHOD, &item(&format!("{FOLDER}/a.flac")), 0);

        assert_eq!(album, Ok(None));
    }

    // nornheim: SOFT-106
    #[test]
    fn track_under_no_music_folder_is_on_no_album_that_has_a_loudness() {
        let (_folder, mut database, reader) = library(&[]);
        store(&mut database, &[read("/downloads/a.flac")]);
        let key = item("/downloads/a.flac");
        database
            .apply(
                &[Change::Measured(
                    Piece {
                        item: key.clone(),
                        subsong: 0,
                        stamp: stamp(),
                    },
                    done(tone(-10.0)),
                )],
                1000,
            )
            .unwrap();

        assert_eq!(reader.album_measured(METHOD, &key, 0), Ok(None));
    }

    /// Prints how long the worker's questions take of a large library,
    /// none, half and all of it measured:
    ///
    /// ```text
    /// cargo test --release -p softaux-library questions_of_a_hundred_thousand \
    ///     -- --ignored --nocapture
    /// ```
    // nornheim: SOFT-107/AC10
    #[test]
    #[ignore = "a measurement: it takes a while and prints what it finds"]
    fn questions_of_a_hundred_thousand_tracks_are_timed() {
        use std::time::Instant;
        let tracks: Vec<Stored> = (0..100_000)
            .map(|number| {
                let mut record = untagged(&format!("{number}.flac"));
                if let Ok(metadata) = &mut record.outcome {
                    metadata.album = Some(format!("Album {}", number / 10));
                }
                record
            })
            .collect();
        let (_folder, mut database, reader) = library(&tracks);
        let measured = done(tone(-20.0));
        let mut counted = Vec::new();
        for upto in [0, 50_000, 100_000_u64] {
            let changes: Vec<Change> = (counted.last().map_or(0, |last: &Progress| last.measured)
                ..upto)
                // The newest are measured first.
                .map(|number| {
                    Change::Measured(
                        piece(&format!("{}.flac", 99_999 - number)),
                        measured.clone(),
                    )
                })
                .collect();
            database.apply(&changes, 1000).unwrap();
            let asked = Instant::now();
            let batch = reader.to_measure(METHOD, &[], 64).unwrap().len();
            let listed = asked.elapsed();
            let asked = Instant::now();
            counted.push(reader.measuring_progress(METHOD).unwrap());
            println!(
                "{upto} measured: {batch} listed in {listed:.1?}, counted in {:.1?}",
                asked.elapsed()
            );
        }

        assert_eq!(
            counted
                .iter()
                .map(|count| count.measured)
                .collect::<Vec<_>>(),
            [0, 50_000, 100_000]
        );
    }
}
