//! The library's database: what is known about the listener's music files,
//! kept between runs in one SQLite file.
//!
//! Design: "Indexed Library Design" in Nornheim Architect.
//!
//! Everything in it can be made from the files again. That is what lets a
//! database that cannot be read be moved out of the way and made anew,
//! where a file holding something of the listener's own would have to be
//! repaired. What was measured of the tracks takes hours to make, though,
//! so a database of an older layout is brought up to date and kept.
//!
//! One connection writes, on the [`writer`]'s thread. Whoever asks
//! questions has a [`Reader`] of their own and does not wait for it.

mod layout;
pub mod measured;
pub mod search;
pub mod views;
pub mod writer;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, Transaction, params};

use crate::fold::{fold, plain};
use crate::metadata::{ReplayGain, TrackMetadata};
use crate::source::{ContainerId, ItemKey, Stamp};

pub use layout::VERSION as LAYOUT_VERSION;

/// The database's file name in the player's data folder.
pub const FILE_NAME: &str = "library.db";

/// What is put after the name of a database that is moved out of the way.
const ASIDE: &str = ".aside";

/// The files SQLite keeps beside a database while it is in use.
const BESIDE: [&str; 2] = ["-wal", "-shm"];

/// What reading one piece of an item came to, with the item as it was
/// then.
#[derive(Debug, Clone, PartialEq)]
pub struct Stored {
    pub item: ItemKey,
    /// The music folder the item was found under, when a scan found it.
    /// `None` leaves the item with the root it has, if it has one.
    pub root: Option<RootKey>,
    /// Which piece of the item; 0 for an item that is one piece.
    pub subsong: u32,
    /// The item's stamp when it was read. Kept as the source gave it and
    /// compared for being the same, nothing else.
    pub stamp: Stamp,
    /// The metadata, or why the item could not be read for it.
    pub outcome: Result<TrackMetadata, String>,
}

/// A container the listener has named, a music folder: its source and
/// which container of the source it is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RootKey {
    pub source: String,
    pub container: ContainerId,
}

/// An item as the database knows it, for comparing with what a source
/// lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    /// The item's id in its container.
    pub item: Vec<u8>,
    pub stamp: Stamp,
    /// Whether it belongs to a root.
    pub rooted: bool,
    /// Whether its first piece has been read, or has failed to be.
    pub read: bool,
}

/// Something to write.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// What reading a track came to.
    Read(Box<Stored>),
    /// What is kept of an item was asked for and used.
    Used(ItemKey),
    /// These are the roots, all of them. A root that is not among them
    /// goes, with every file under it.
    Roots(Vec<RootKey>),
    /// Whether a root could be listed.
    Available(RootKey, bool),
    /// An item known already was found under a root, and belongs to it
    /// from now on.
    Adopt(ItemKey, RootKey),
    /// An item is no longer there.
    Remove(ItemKey),
    /// A container of a root is no longer there, and nor is anything that
    /// was in it.
    RemoveContainer(RootKey, ContainerId),
    /// What measuring a piece of an item came to.
    Measured(measured::Piece, measured::Measuring),
}

/// Why the database cannot be used. The Library then runs without it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DatabaseError {
    #[error("the folder {} could not be made: {reason}", folder.display())]
    Folder { folder: PathBuf, reason: String },
    #[error("the database that could not be read could not be moved out of the way: {0}")]
    NotSetAside(String),
    #[error("{0}")]
    Sqlite(String),
}

impl From<rusqlite::Error> for DatabaseError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error.to_string())
    }
}

/// Why a database file was moved out of the way and a new one made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unreadable {
    /// It was written by another version of the player, with tables this
    /// version has no way of bringing up to date.
    #[error("it has layout {found}, and this version of the player reads layout {LAYOUT_VERSION}")]
    Layout { found: u32 },
    /// It is not a database, or SQLite finds it damaged.
    #[error("{0}")]
    Damaged(String),
}

/// What opening the database found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    /// There was none, and one was made.
    Made,
    /// The one that was there.
    Existing,
    /// The one that was there could not be read. It is now at `moved_to`,
    /// and a new one was made.
    Remade { why: Unreadable, moved_to: PathBuf },
}

/// Why a database file cannot be used as it is.
enum Trouble {
    Unreadable(Unreadable),
    Unavailable(DatabaseError),
}

impl From<rusqlite::Error> for Trouble {
    /// SQLite saying that the file is not a database, or is a damaged one,
    /// is about the file. Anything else (no permission, a full disk) is
    /// about where it is, and a new file would fare no better.
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) => {
                Self::Unreadable(Unreadable::Damaged(error.to_string()))
            }
            _ => Self::Unavailable(error.into()),
        }
    }
}

/// The connection that writes.
pub struct Database {
    connection: Connection,
    path: PathBuf,
}

impl Database {
    /// Opens the database at `path`, making it and its folder when they are
    /// not there. A file that cannot be read as the player's database is
    /// moved out of the way and a new one made in its place.
    pub fn open(path: &Path) -> Result<(Self, Opened), DatabaseError> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|error| DatabaseError::Folder {
                folder: folder.to_owned(),
                reason: error.to_string(),
            })?;
        }
        match Self::open_as_it_is(path) {
            Ok((database, made)) => {
                let opened = if made { Opened::Made } else { Opened::Existing };
                Ok((database, opened))
            }
            Err(Trouble::Unavailable(error)) => Err(error),
            Err(Trouble::Unreadable(why)) => {
                let moved_to = set_aside(path)
                    .map_err(|error| DatabaseError::NotSetAside(error.to_string()))?;
                match Self::open_as_it_is(path) {
                    Ok((database, _)) => Ok((database, Opened::Remade { why, moved_to })),
                    Err(Trouble::Unavailable(error)) => Err(error),
                    Err(Trouble::Unreadable(why)) => Err(DatabaseError::Sqlite(why.to_string())),
                }
            }
        }
    }

    /// Opens the file that is there, or makes one. The flag says whether
    /// the tables were made now.
    fn open_as_it_is(path: &Path) -> Result<(Self, bool), Trouble> {
        let mut connection = Connection::open(path)?;
        // The player's own folding of names, for the statements that put
        // tracks under their artists and fill the search index.
        connection.create_scalar_function(
            "plain",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |context| Ok(context.get::<Option<String>>(0)?.map(|text| plain(&text))),
        )?;
        // The first thing that reads the file, and so where a file that is
        // not a database is found out.
        let found = layout::version(&connection)?;
        // Readers do not wait for the writer in this mode, and a
        // transaction is safe against a crash of the player without being
        // forced to the disk one by one.
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        connection.pragma_update(None, "foreign_keys", true)?;
        let made = match found {
            0 => {
                // A file with tables and no layout number is somebody
                // else's database: making ours in it fails, and it is set
                // aside like any other that cannot be read.
                layout::make(&mut connection).map_err(|error| match Trouble::from(error) {
                    Trouble::Unavailable(DatabaseError::Sqlite(text))
                        if text.contains("already exists") =>
                    {
                        Trouble::Unreadable(Unreadable::Damaged(text))
                    }
                    other => other,
                })?;
                true
            }
            LAYOUT_VERSION => false,
            newer if newer > LAYOUT_VERSION => {
                return Err(Trouble::Unreadable(Unreadable::Layout { found: newer }));
            }
            older => {
                if !layout::bring_up_to_date(&mut connection, older)? {
                    return Err(Trouble::Unreadable(Unreadable::Layout { found: older }));
                }
                false
            }
        };
        Ok((
            Self {
                connection,
                path: path.to_owned(),
            },
            made,
        ))
    }

    /// Where the database is, for opening a [`Reader`] on it.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes some changes, all of them or none of them. `now`, in seconds
    /// since 1970, is when the files they are about were last used.
    ///
    /// Answers whether the library, what its views show, may be different
    /// for it: a change to a file under no root is not one.
    pub fn apply(&mut self, changes: &[Change], now: i64) -> Result<bool, DatabaseError> {
        let transaction = self.connection.transaction()?;
        let mut library_changed = false;
        // The containers whose tracks are to be put under their artists
        // anew.
        let mut regroup: HashSet<(&str, &ContainerId)> = HashSet::new();
        for change in changes {
            match change {
                Change::Read(record) => {
                    if store_one(&transaction, record, now)? {
                        library_changed = true;
                        regroup.insert((&record.item.source, &record.item.container));
                    }
                }
                Change::Used(item) => {
                    transaction
                        .prepare_cached(
                            "UPDATE files SET last_used = ?4
                             WHERE source = ?1 AND container = ?2 AND item = ?3",
                        )?
                        .execute(params![item.source, item.container.0, item.item, now])?;
                }
                Change::Roots(roots) => {
                    set_roots(&transaction, roots)?;
                    library_changed = true;
                }
                Change::Available(root, available) => {
                    library_changed = true;
                    transaction
                        .prepare_cached(
                            "UPDATE roots SET available = ?3 WHERE source = ?1 AND container = ?2",
                        )?
                        .execute(params![root.source, root.container.0, available])?;
                }
                Change::Adopt(item, root) => {
                    library_changed = true;
                    regroup.insert((&item.source, &item.container));
                    transaction
                        .prepare_cached(
                            "UPDATE files
                             SET root = (SELECT id FROM roots WHERE source = ?4 AND container = ?5)
                             WHERE source = ?1 AND container = ?2 AND item = ?3",
                        )?
                        .execute(params![
                            item.source,
                            item.container.0,
                            item.item,
                            root.source,
                            root.container.0
                        ])?;
                }
                Change::Remove(item) => {
                    let rooted = transaction
                        .prepare_cached(
                            "DELETE FROM files
                             WHERE source = ?1 AND container = ?2 AND item = ?3
                             RETURNING root IS NOT NULL",
                        )?
                        .query_row(params![item.source, item.container.0, item.item], |row| {
                            row.get::<_, bool>(0)
                        })
                        .optional()?;
                    if rooted == Some(true) {
                        library_changed = true;
                        regroup.insert((&item.source, &item.container));
                    }
                }
                Change::Measured(piece, measuring) => {
                    measured::store(&transaction, piece, measuring)?;
                }
                Change::RemoveContainer(root, container) => {
                    library_changed = true;
                    transaction
                        .prepare_cached(
                            "DELETE FROM files
                             WHERE container = ?3 AND root =
                                (SELECT id FROM roots WHERE source = ?1 AND container = ?2)",
                        )?
                        .execute(params![root.source, root.container.0, container.0])?;
                }
            }
        }
        for (source, container) in regroup {
            file_under_artists(&transaction, source, container)?;
        }
        transaction.commit()?;
        Ok(library_changed)
    }

    /// How many items under the roots could not be read.
    pub fn unreadable(&self) -> Result<u64, DatabaseError> {
        let count: i64 = self.connection.query_row(
            "SELECT count(DISTINCT files.id) FROM tracks JOIN files ON files.id = tracks.file
             WHERE tracks.failure IS NOT NULL AND files.root IS NOT NULL",
            [],
            |row| row.get(0),
        )?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// Forgets the tracks that could not be read, so that they are tried
    /// again. Why a file could not be read is as often about the player as
    /// about the file: a decoder that was not installed, or has been
    /// replaced by a better one, or a disk that was slow. So a failure is
    /// kept for as long as the player runs and no longer.
    pub fn forget_failures(&mut self) -> Result<(), DatabaseError> {
        self.connection
            .execute("DELETE FROM tracks WHERE failure IS NOT NULL", [])?;
        Ok(())
    }

    /// Makes the search index anew from the tracks when the two do not have
    /// the same number of rows. They are written together and so do not
    /// come apart; this is for a database that something else has been at.
    pub fn mend_search(&mut self) -> Result<(), DatabaseError> {
        let transaction = self.connection.transaction()?;
        let count = |table: &str| -> rusqlite::Result<i64> {
            transaction.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
        };
        if count("search")? != count("tracks WHERE filed_under IS NOT NULL")? {
            transaction.execute_batch(&format!(
                "DELETE FROM search;
                 INSERT INTO search ({SEARCH_COLUMNS}) SELECT {SEARCH_VALUES} FROM tracks
                 WHERE filed_under IS NOT NULL;"
            ))?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Of the files that are under no root, keeps the `bound` used last and
    /// removes the rest, with what was read of them. A file under a root is
    /// in the library for as long as it is there, used or not.
    pub fn trim(&mut self, bound: usize) -> Result<(), DatabaseError> {
        self.connection.execute(
            "DELETE FROM files WHERE root IS NULL AND id NOT IN (
                SELECT id FROM files WHERE root IS NULL
                ORDER BY last_used DESC, id DESC LIMIT ?1
            )",
            [i64::try_from(bound).unwrap_or(i64::MAX)],
        )?;
        Ok(())
    }
}

/// Moves a database file and what SQLite keeps beside it out of the way,
/// over whatever was moved out of the way before: one is kept, for whoever
/// wants to look at it, and no more.
fn set_aside(path: &Path) -> std::io::Result<PathBuf> {
    let with = |suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    let aside = with(ASIDE);
    for beside in BESIDE {
        let _ = std::fs::remove_file(with(&format!("{ASIDE}{beside}")));
        let _ = std::fs::rename(with(beside), with(&format!("{ASIDE}{beside}")));
    }
    // Renaming over a file that is there fails on Windows.
    let _ = std::fs::remove_file(&aside);
    std::fs::rename(path, &aside)?;
    Ok(aside)
}

/// The columns of the search index, and what a track has in each.
const SEARCH_COLUMNS: &str = "rowid, title, artist, album, album_artist, genre, listed, words";
const SEARCH_VALUES: &str = "id, coalesce(plain(title), ''), coalesce(plain(artist), ''), \
    coalesce(plain(album), ''), coalesce(plain(album_artist), ''), coalesce(plain(genre), ''), \
    plain(filed_under), words_folded";

/// The key compilations are listed under, and an artist of that name.
pub const VARIOUS_ARTISTS: &str = "various artists";

/// Puts the tracks of a container under their artists anew.
///
/// A track is listed under its album artist. One without is listed under
/// its artist, unless the tracks in its container with the same album
/// title and no album artist have different artists among them: those are
/// a compilation, and it is the container that says they belong together.
/// A track that is not in the library is listed under nothing.
fn file_under_artists(
    transaction: &Transaction<'_>,
    source: &str,
    container: &ContainerId,
) -> rusqlite::Result<()> {
    transaction
        .prepare_cached(
            "UPDATE tracks SET filed_under = CASE
                WHEN failure IS NOT NULL
                    OR (SELECT root FROM files WHERE files.id = tracks.file) IS NULL
                    THEN NULL
                WHEN album_artist_folded IS NOT NULL THEN album_artist_folded
                WHEN album_folded IS NOT NULL AND (
                    SELECT count(DISTINCT coalesce(others.artist_folded, ''))
                    FROM tracks AS others JOIN files ON files.id = others.file
                    WHERE files.source = ?1 AND files.container = ?2
                        AND files.root IS NOT NULL
                        AND others.failure IS NULL
                        AND others.album_artist_folded IS NULL
                        AND others.album_folded = tracks.album_folded
                    ) > 1 THEN ?3
                ELSE coalesce(artist_folded, '')
             END
             WHERE file IN (SELECT id FROM files WHERE source = ?1 AND container = ?2)",
        )?
        .execute(params![source, container.0, VARIOUS_ARTISTS])?;
    transaction
        .prepare_cached(
            "UPDATE tracks SET filed_sort =
                CASE WHEN filed_under = '' THEN char(1114111) ELSE plain(filed_under) END
             WHERE file IN (SELECT id FROM files WHERE source = ?1 AND container = ?2)",
        )?
        .execute(params![source, container.0])?;
    // What search finds by follows: the tracks of the container that are
    // in the library, and no others.
    transaction
        .prepare_cached(
            "DELETE FROM search WHERE rowid IN (
                SELECT tracks.id FROM tracks JOIN files ON files.id = tracks.file
                WHERE files.source = ?1 AND files.container = ?2)",
        )?
        .execute(params![source, container.0])?;
    transaction
        .prepare_cached(&format!(
            "INSERT INTO search ({SEARCH_COLUMNS}) SELECT {SEARCH_VALUES} FROM tracks
             WHERE filed_under IS NOT NULL
                AND file IN (SELECT id FROM files WHERE source = ?1 AND container = ?2)"
        ))?
        .execute(params![source, container.0])?;
    Ok(())
}

/// A track's title, artist, album, album artist and genre, each folded,
/// with a space between them and at both ends.
fn words_of(metadata: &TrackMetadata, fold: fn(&str) -> String) -> String {
    let mut words = String::from(" ");
    for name in [
        &metadata.title,
        &metadata.artist,
        &metadata.album,
        &metadata.album_artist,
        &metadata.genre,
    ]
    .into_iter()
    .flatten()
    {
        words.push_str(&fold(name));
        words.push(' ');
    }
    words
}

/// A name as it is compared, or nothing where it folds to nothing.
fn folded(name: Option<&String>) -> Option<String> {
    name.map(|name| fold(name))
        .filter(|folded| !folded.is_empty())
}

/// Makes the roots these and no others. A root that is there already keeps
/// its files; one that is left out loses them with itself.
fn set_roots(transaction: &Transaction<'_>, roots: &[RootKey]) -> rusqlite::Result<()> {
    let kept: Vec<(i64, String, Vec<u8>)> = transaction
        .prepare_cached("SELECT id, source, container FROM roots")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, source, container) in &kept {
        let named = roots
            .iter()
            .any(|root| root.source == *source && root.container.0 == *container);
        if !named {
            transaction
                .prepare_cached("DELETE FROM roots WHERE id = ?1")?
                .execute([id])?;
        }
    }
    for root in roots {
        transaction
            .prepare_cached("INSERT OR IGNORE INTO roots (source, container) VALUES (?1, ?2)")?
            .execute(params![root.source, root.container.0])?;
    }
    Ok(())
}

/// Stores what was read of a piece of an item. Answers whether the item is
/// under a root.
fn store_one(transaction: &Transaction<'_>, record: &Stored, now: i64) -> rusqlite::Result<bool> {
    let key = &record.item;
    // A root that is not there (it was taken away while the item was being
    // read) finds no row, and the item is stored without one.
    let root_source = record.root.as_ref().map(|root| root.source.as_str());
    let root_container = record.root.as_ref().map(|root| root.container.0.as_slice());
    let known = transaction
        .prepare_cached(
            "SELECT id, stamp FROM files WHERE source = ?1 AND container = ?2 AND item = ?3",
        )?
        .query_row(params![key.source, key.container.0, key.item], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
        })
        .optional()?;
    let file = match known {
        Some((file, kept_stamp)) => {
            if kept_stamp != record.stamp.0 {
                // The item has changed, so what was read of its other
                // pieces no longer holds either.
                transaction
                    .prepare_cached("DELETE FROM tracks WHERE file = ?1")?
                    .execute([file])?;
                // Nor does what was measured of it.
                transaction
                    .prepare_cached("DELETE FROM measurements WHERE file = ?1")?
                    .execute([file])?;
            }
            transaction
                .prepare_cached(
                    "UPDATE files SET stamp = ?2, last_used = ?3,
                        root = coalesce(
                            (SELECT id FROM roots WHERE source = ?4 AND container = ?5), root)
                     WHERE id = ?1",
                )?
                .execute(params![
                    file,
                    record.stamp.0,
                    now,
                    root_source,
                    root_container
                ])?;
            file
        }
        None => {
            transaction
                .prepare_cached(
                    "INSERT INTO files (source, container, item, stamp, last_used, root)
                     VALUES (?1, ?2, ?3, ?4, ?5,
                        (SELECT id FROM roots WHERE source = ?6 AND container = ?7))",
                )?
                .execute(params![
                    key.source,
                    key.container.0,
                    key.item,
                    record.stamp.0,
                    now,
                    root_source,
                    root_container
                ])?;
            transaction.last_insert_rowid()
        }
    };

    // The tags outside the standard set go with the track's row.
    transaction
        .prepare_cached("DELETE FROM tracks WHERE file = ?1 AND subsong = ?2")?
        .execute(params![file, record.subsong])?;
    match &record.outcome {
        Err(failure) => {
            transaction
                .prepare_cached("INSERT INTO tracks (file, subsong, failure) VALUES (?1, ?2, ?3)")?
                .execute(params![file, record.subsong, failure])?;
        }
        Ok(metadata) => {
            transaction
                .prepare_cached(
                    "INSERT INTO tracks (
                        file, subsong, title, artist, album, album_artist,
                        track_number, track_total, disc_number, disc_total,
                        date, genre, comment,
                        track_gain, track_peak, album_gain, album_peak,
                        duration, format_name, sample_rate, bits_per_sample,
                        bit_rate, lossless, subsongs,
                        artist_folded, album_folded, album_artist_folded, genre_folded,
                        words_folded
                    ) VALUES (
                        ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                        ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24,
                        ?25, ?26, ?27, ?28, ?29
                    )",
                )?
                .execute(params![
                    file,
                    record.subsong,
                    metadata.title,
                    metadata.artist,
                    metadata.album,
                    metadata.album_artist,
                    metadata.track_number,
                    metadata.track_total,
                    metadata.disc_number,
                    metadata.disc_total,
                    metadata.date,
                    metadata.genre,
                    metadata.comment,
                    metadata.replay_gain.track_gain,
                    metadata.replay_gain.track_peak,
                    metadata.replay_gain.album_gain,
                    metadata.replay_gain.album_peak,
                    metadata
                        .duration
                        .and_then(|duration| i64::try_from(duration.as_nanos()).ok()),
                    metadata.format_name,
                    metadata.sample_rate,
                    metadata.bits_per_sample,
                    metadata.bit_rate,
                    metadata.lossless,
                    metadata.subsongs,
                    folded(metadata.artist.as_ref()),
                    folded(metadata.album.as_ref()),
                    folded(metadata.album_artist.as_ref()),
                    folded(metadata.genre.as_ref()),
                    words_of(metadata, fold),
                ])?;
            let track = transaction.last_insert_rowid();
            let mut insert = transaction.prepare_cached(
                "INSERT INTO other_tags (track, position, key, value) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (position, (key, value)) in metadata.other.iter().enumerate() {
                insert.execute(params![
                    track,
                    i64::try_from(position).unwrap_or(i64::MAX),
                    key,
                    value
                ])?;
            }
        }
    }
    transaction
        .prepare_cached("SELECT root IS NOT NULL FROM files WHERE id = ?1")?
        .query_row([file], |row| row.get(0))
}

/// A connection that asks and never writes.
pub struct Reader {
    connection: Connection,
}

impl Reader {
    /// Opens the database that is at `path`. It is not made when it is not
    /// there: that is the writing connection's to do.
    pub fn open(path: &Path) -> Result<Self, DatabaseError> {
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Ok(Self { connection })
    }

    /// The layout the database has.
    pub fn layout_version(&self) -> Result<u32, DatabaseError> {
        Ok(layout::version(&self.connection)?)
    }

    /// The items the database has in a container, whatever root they are
    /// under, for comparing with what the source lists there.
    pub fn items_in(
        &self,
        source: &str,
        container: &ContainerId,
    ) -> Result<Vec<Known>, DatabaseError> {
        let known = self
            .connection
            .prepare_cached(
                "SELECT item, stamp, root IS NOT NULL,
                    EXISTS (SELECT 1 FROM tracks
                            WHERE file = files.id AND subsong = 0 AND failure IS NULL)
                 FROM files WHERE source = ?1 AND container = ?2",
            )?
            .query_map(params![source, container.0], |row| {
                Ok(Known {
                    item: row.get(0)?,
                    stamp: Stamp(row.get(1)?),
                    rooted: row.get(2)?,
                    read: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(known)
    }

    /// The containers that hold files of a root.
    pub fn containers_of(&self, root: &RootKey) -> Result<Vec<ContainerId>, DatabaseError> {
        let containers = self
            .connection
            .prepare_cached(
                "SELECT DISTINCT container FROM files WHERE root =
                    (SELECT id FROM roots WHERE source = ?1 AND container = ?2)",
            )?
            .query_map(params![root.source, root.container.0], |row| {
                Ok(ContainerId(row.get(0)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(containers)
    }

    /// The roots, each with whether it could be listed when it was last
    /// looked at.
    pub fn roots(&self) -> Result<Vec<(RootKey, bool)>, DatabaseError> {
        let roots = self
            .connection
            .prepare_cached("SELECT source, container, available FROM roots ORDER BY id")?
            .query_map([], |row| {
                Ok((
                    RootKey {
                        source: row.get(0)?,
                        container: ContainerId(row.get(1)?),
                    },
                    row.get(2)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(roots)
    }

    /// An item's stamp when it was last read or found. `None` for an item
    /// that is not known.
    pub fn stamp(&self, item: &ItemKey) -> Result<Option<Stamp>, DatabaseError> {
        Ok(self
            .connection
            .prepare_cached(
                "SELECT stamp FROM files WHERE source = ?1 AND container = ?2 AND item = ?3",
            )?
            .query_row(params![item.source, item.container.0, item.item], |row| {
                Ok(Stamp(row.get(0)?))
            })
            .optional()?)
    }

    /// What is kept of a piece of an item, with the item's stamp when it
    /// was read. `None` when it has not been read.
    pub fn stored(&self, item: &ItemKey, subsong: u32) -> Result<Option<Stored>, DatabaseError> {
        let row = self
            .connection
            .prepare_cached(
                "SELECT tracks.id, files.stamp,
                        roots.source AS root_source, roots.container AS root_container,
                        tracks.*
                 FROM files JOIN tracks ON tracks.file = files.id
                    LEFT JOIN roots ON roots.id = files.root
                 WHERE files.source = ?1 AND files.container = ?2 AND files.item = ?3
                   AND tracks.subsong = ?4",
            )?
            .query_row(
                params![item.source, item.container.0, item.item, subsong],
                |row| {
                    let id: i64 = row.get(0)?;
                    let stamp = Stamp(row.get("stamp")?);
                    let root = match (row.get("root_source")?, row.get("root_container")?) {
                        (Some(source), Some(container)) => Some(RootKey {
                            source,
                            container: ContainerId(container),
                        }),
                        _ => None,
                    };
                    let outcome = match row.get::<_, Option<String>>("failure")? {
                        Some(failure) => Err(failure),
                        None => Ok(TrackMetadata {
                            title: row.get("title")?,
                            artist: row.get("artist")?,
                            album: row.get("album")?,
                            album_artist: row.get("album_artist")?,
                            track_number: row.get("track_number")?,
                            track_total: row.get("track_total")?,
                            disc_number: row.get("disc_number")?,
                            disc_total: row.get("disc_total")?,
                            date: row.get("date")?,
                            genre: row.get("genre")?,
                            comment: row.get("comment")?,
                            replay_gain: ReplayGain {
                                track_gain: row.get("track_gain")?,
                                track_peak: row.get("track_peak")?,
                                album_gain: row.get("album_gain")?,
                                album_peak: row.get("album_peak")?,
                            },
                            other: Vec::new(),
                            duration: row.get::<_, Option<i64>>("duration")?.map(|nanoseconds| {
                                Duration::from_nanos(nanoseconds.unsigned_abs())
                            }),
                            format_name: row.get("format_name")?,
                            sample_rate: row.get("sample_rate")?,
                            bits_per_sample: row.get("bits_per_sample")?,
                            bit_rate: row.get("bit_rate")?,
                            lossless: row.get("lossless")?,
                            subsongs: row.get("subsongs")?,
                        }),
                    };
                    Ok((id, stamp, root, outcome))
                },
            )
            .optional()?;
        let Some((id, stamp, root, mut outcome)) = row else {
            return Ok(None);
        };
        if let Ok(metadata) = &mut outcome {
            metadata.other = self
                .connection
                .prepare_cached(
                    "SELECT key, value FROM other_tags WHERE track = ?1 ORDER BY position",
                )?
                .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(Some(Stored {
            item: item.clone(),
            root,
            subsong,
            stamp,
            outcome,
        }))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::source::local;

    /// A folder to keep a database in, and where the database goes in it.
    pub fn place() -> (TempDir, PathBuf) {
        let folder = TempDir::new().unwrap();
        let path = folder.path().join(FILE_NAME);
        (folder, path)
    }

    pub fn stamp() -> Stamp {
        Stamp(b"as it was when it was read".to_vec())
    }

    /// The item a file at this path is for the local source.
    pub fn item(path: &str) -> ItemKey {
        local::item(Path::new(path))
    }

    /// A track read with every field filled.
    pub fn read(path: &str) -> Stored {
        Stored {
            item: item(path),
            root: None,
            subsong: 0,
            stamp: stamp(),
            outcome: Ok(TrackMetadata {
                title: Some("Jóga".into()),
                artist: Some("Björk".into()),
                album: Some("Homogenic".into()),
                album_artist: Some("Björk".into()),
                track_number: Some(2),
                track_total: Some(10),
                disc_number: Some(1),
                disc_total: Some(1),
                date: Some("1997-09-22".into()),
                genre: Some("Electronic".into()),
                comment: Some("From the CD".into()),
                replay_gain: ReplayGain {
                    track_gain: Some(-7.25),
                    track_peak: Some(0.988_5),
                    album_gain: Some(-6.5),
                    album_peak: Some(1.0),
                },
                other: vec![
                    ("LABEL".into(), "One Little Indian".into()),
                    ("ISRC".into(), "GBAAA9700002".into()),
                ],
                duration: Some(Duration::new(305, 333_333_333)),
                format_name: "FLAC".into(),
                sample_rate: 44_100,
                bits_per_sample: Some(16),
                bit_rate: Some(987_000),
                lossless: true,
                subsongs: 1,
            }),
        }
    }

    /// Writes what was read of some tracks, as read at second 1000.
    pub fn store(database: &mut Database, records: &[Stored]) {
        let changes: Vec<Change> = records
            .iter()
            .cloned()
            .map(|record| Change::Read(Box::new(record)))
            .collect();
        database.apply(&changes, 1000).unwrap();
    }

    fn stored_and_read_back(record: &Stored) -> Option<Stored> {
        let (_folder, path) = place();
        let (mut database, _) = Database::open(&path).unwrap();
        store(&mut database, std::slice::from_ref(record));
        Reader::open(&path)
            .unwrap()
            .stored(&record.item, record.subsong)
            .unwrap()
    }

    // nornheim: SOFT-80/AC1
    #[test]
    fn opening_where_there_is_no_database_makes_one() {
        let (_folder, path) = place();

        let (_database, opened) = Database::open(&path).unwrap();

        assert_eq!(opened, Opened::Made);
    }

    // nornheim: SOFT-80/AC1
    #[test]
    fn database_just_made_has_the_layout_of_this_version() {
        let (_folder, path) = place();
        let _database = Database::open(&path).unwrap();

        let version = Reader::open(&path).unwrap().layout_version().unwrap();

        assert_eq!(version, LAYOUT_VERSION);
    }

    // nornheim: SOFT-80/AC1
    #[test]
    fn opening_makes_the_folder_the_database_is_to_be_in() {
        let (folder, _) = place();
        let path = folder.path().join("data/softaux-player").join(FILE_NAME);

        let (_database, opened) = Database::open(&path).unwrap();

        assert_eq!((opened, path.is_file()), (Opened::Made, true));
    }

    // nornheim: SOFT-80/AC1
    #[test]
    fn opening_a_database_made_before_finds_it_as_it_was() {
        let (_folder, path) = place();
        let record = read("/music/joga.flac");
        {
            let (mut database, _) = Database::open(&path).unwrap();
            store(&mut database, std::slice::from_ref(&record));
        }

        let (_database, opened) = Database::open(&path).unwrap();

        let kept = Reader::open(&path)
            .unwrap()
            .stored(&record.item, record.subsong)
            .unwrap();
        assert_eq!((opened, kept), (Opened::Existing, Some(record)));
    }

    // nornheim: SOFT-80/AC2
    #[test]
    fn track_stored_is_read_back_with_every_value_it_had() {
        let record = read("/music/Björk/Homogenic/02 Jóga.flac");

        assert_eq!(stored_and_read_back(&record), Some(record));
    }

    // nornheim: SOFT-80/AC2
    #[test]
    fn track_without_tags_is_read_back_with_every_field_unset() {
        let record = Stored {
            item: item("/music/untagged.flac"),
            root: None,
            subsong: 0,
            stamp: Stamp(Vec::new()),
            outcome: Ok(TrackMetadata::default()),
        };

        assert_eq!(stored_and_read_back(&record), Some(record));
    }

    // nornheim: SOFT-80/AC2
    #[test]
    fn track_that_could_not_be_read_is_read_back_with_the_reason() {
        let record = Stored {
            item: item("/music/broken.flac"),
            root: None,
            subsong: 0,
            stamp: stamp(),
            outcome: Err("the decoder took too long".into()),
        };

        assert_eq!(stored_and_read_back(&record), Some(record));
    }

    // nornheim: SOFT-80/AC2
    #[cfg(unix)]
    #[test]
    fn track_whose_file_name_is_not_unicode_is_read_back_under_the_name_it_has() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let record = Stored {
            item: local::item(&Path::new("/music").join(OsStr::from_bytes(b"caf\xe9.flac"))),
            ..read("/music/x.flac")
        };

        assert_eq!(stored_and_read_back(&record), Some(record));
    }

    // nornheim: SOFT-80/AC2
    #[test]
    fn piece_of_a_file_is_read_back_as_that_piece() {
        let (_folder, path) = place();
        let (mut database, _) = Database::open(&path).unwrap();
        let piece = |subsong, title: &str| {
            let mut record = read("/music/tune.mod");
            record.subsong = subsong;
            if let Ok(metadata) = &mut record.outcome {
                metadata.title = Some(title.into());
            }
            record
        };
        store(&mut database, &[piece(0, "Intro"), piece(3, "Boss fight")]);

        let kept = Reader::open(&path)
            .unwrap()
            .stored(&item("/music/tune.mod"), 3)
            .unwrap();

        assert_eq!(kept, Some(piece(3, "Boss fight")));
    }

    // nornheim: SOFT-80/AC2
    #[test]
    fn track_that_was_never_stored_is_read_back_as_none() {
        let (_folder, path) = place();
        let _database = Database::open(&path).unwrap();

        let kept = Reader::open(&path)
            .unwrap()
            .stored(&item("/music/unknown.flac"), 0)
            .unwrap();

        assert_eq!(kept, None);
    }

    // nornheim: SOFT-80/AC2
    #[test]
    fn track_stored_again_is_read_back_as_it_was_stored_last() {
        let (_folder, path) = place();
        let (mut database, _) = Database::open(&path).unwrap();
        let first = read("/music/joga.flac");
        let mut second = first.clone();
        if let Ok(metadata) = &mut second.outcome {
            metadata.title = Some("Jóga (remastered)".into());
            metadata.other = vec![("LABEL".into(), "Polydor".into())];
        }
        store(&mut database, &[first]);

        store(&mut database, std::slice::from_ref(&second));

        let kept = Reader::open(&path)
            .unwrap()
            .stored(&second.item, second.subsong)
            .unwrap();
        assert_eq!(kept, Some(second));
    }

    // nornheim: SOFT-80/AC2
    #[test]
    fn storing_a_piece_of_a_file_that_has_changed_drops_what_was_kept_of_its_other_pieces() {
        let (_folder, path) = place();
        let (mut database, _) = Database::open(&path).unwrap();
        let mut other_piece = read("/music/tune.mod");
        other_piece.subsong = 1;
        store(&mut database, std::slice::from_ref(&other_piece));
        let mut changed = read("/music/tune.mod");
        changed.stamp = Stamp(b"as it is now".to_vec());

        store(&mut database, &[changed]);

        let kept = Reader::open(&path)
            .unwrap()
            .stored(&other_piece.item, other_piece.subsong)
            .unwrap();
        assert_eq!(kept, None);
    }

    // nornheim: SOFT-90/AC5
    #[test]
    fn track_stored_for_one_source_is_not_found_under_another_with_the_same_ids() {
        let (_folder, path) = place();
        let (mut database, _) = Database::open(&path).unwrap();
        let record = read("/music/joga.flac");
        store(&mut database, std::slice::from_ref(&record));
        let elsewhere = ItemKey {
            source: "a server".into(),
            ..record.item.clone()
        };

        let kept = Reader::open(&path).unwrap().stored(&elsewhere, 0).unwrap();

        assert_eq!(kept, None);
    }

    // nornheim: SOFT-90/AC5
    #[test]
    fn items_with_the_same_id_in_two_sources_are_each_read_back_as_stored() {
        let (_folder, path) = place();
        let (mut database, _) = Database::open(&path).unwrap();
        let here = read("/music/joga.flac");
        let mut there = here.clone();
        there.item.source = "a server".into();
        if let Ok(metadata) = &mut there.outcome {
            metadata.title = Some("Jóga (from the server)".into());
        }
        store(&mut database, &[here.clone(), there.clone()]);

        let reader = Reader::open(&path).unwrap();
        let kept = [&here, &there].map(|record| reader.stored(&record.item, 0).unwrap());

        assert_eq!(kept, [Some(here), Some(there)]);
    }

    /// A database with nothing in it but a layout number.
    pub fn with_layout(path: &Path, version: u32) {
        let connection = Connection::open(path).unwrap();
        connection
            .pragma_update(None, "user_version", version)
            .unwrap();
    }

    // nornheim: SOFT-80/AC3
    #[test]
    fn database_with_a_newer_layout_is_reported_as_remade_for_its_layout() {
        let (_folder, path) = place();
        with_layout(&path, LAYOUT_VERSION + 1);

        let (_database, opened) = Database::open(&path).unwrap();

        assert_eq!(
            opened,
            Opened::Remade {
                why: Unreadable::Layout {
                    found: LAYOUT_VERSION + 1
                },
                moved_to: path.with_file_name("library.db.aside"),
            }
        );
    }

    // nornheim: SOFT-80/AC3
    #[test]
    fn database_with_a_newer_layout_is_kept_beside_the_new_one() {
        let (_folder, path) = place();
        with_layout(&path, LAYOUT_VERSION + 1);

        let _database = Database::open(&path).unwrap();

        let aside = Reader::open(&path.with_file_name("library.db.aside")).unwrap();
        assert_eq!(aside.layout_version().unwrap(), LAYOUT_VERSION + 1);
    }

    // nornheim: SOFT-80/AC3
    #[test]
    fn database_made_in_place_of_one_with_a_newer_layout_has_the_layout_of_this_version() {
        let (_folder, path) = place();
        with_layout(&path, LAYOUT_VERSION + 1);

        let _database = Database::open(&path).unwrap();

        let version = Reader::open(&path).unwrap().layout_version().unwrap();
        assert_eq!(version, LAYOUT_VERSION);
    }

    // nornheim: SOFT-80/AC4
    #[test]
    fn file_that_is_not_a_database_is_kept_beside_the_new_one_byte_for_byte() {
        let (_folder, path) = place();
        let contents = b"This is a text file, and a long enough one for SQLite to have \
            a whole header's worth of bytes to look at and find wanting."
            .repeat(2);
        std::fs::write(&path, &contents).unwrap();

        let _database = Database::open(&path).unwrap();

        let aside = std::fs::read(path.with_file_name("library.db.aside")).unwrap();
        assert_eq!(aside, contents);
    }

    // nornheim: SOFT-80/AC4
    #[test]
    fn database_made_in_place_of_a_file_that_is_not_one_takes_what_is_stored() {
        let (_folder, path) = place();
        std::fs::write(&path, b"not a database ".repeat(64)).unwrap();
        let (mut database, _) = Database::open(&path).unwrap();
        let record = read("/music/joga.flac");

        store(&mut database, std::slice::from_ref(&record));

        let kept = Reader::open(&path)
            .unwrap()
            .stored(&record.item, record.subsong)
            .unwrap();
        assert_eq!(kept, Some(record));
    }

    // nornheim: SOFT-80/AC4
    #[test]
    fn somebody_elses_database_is_moved_out_of_the_way_with_its_tables() {
        let (_folder, path) = place();
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE files (theirs TEXT); INSERT INTO files VALUES ('kept');")
            .unwrap();

        let _database = Database::open(&path).unwrap();

        let theirs: String = Connection::open(path.with_file_name("library.db.aside"))
            .unwrap()
            .query_row("SELECT theirs FROM files", [], |row| row.get(0))
            .unwrap();
        assert_eq!(theirs, "kept");
    }

    // nornheim: SOFT-80/AC4
    #[test]
    fn second_file_set_aside_takes_the_place_of_the_first() {
        let (_folder, path) = place();
        std::fs::write(&path, b"the first ".repeat(64)).unwrap();
        drop(Database::open(&path).unwrap());
        std::fs::write(&path, b"the second ".repeat(64)).unwrap();

        let _database = Database::open(&path).unwrap();

        let aside = std::fs::read(path.with_file_name("library.db.aside")).unwrap();
        assert_eq!(aside, b"the second ".repeat(64));
    }

    // nornheim: SOFT-80/AC5
    #[test]
    fn database_whose_folder_cannot_be_made_is_unavailable_naming_the_folder() {
        let (folder, _) = place();
        let in_the_way = folder.path().join("data");
        std::fs::write(&in_the_way, b"a file where the folder should be").unwrap();

        let error = Database::open(&in_the_way.join(FILE_NAME))
            .map(|(_, opened)| opened)
            .unwrap_err();

        assert!(
            matches!(&error, DatabaseError::Folder { folder, .. } if *folder == in_the_way),
            "{error:?}"
        );
    }

    fn used_at(database: &mut Database, path: &str, now: i64) {
        database
            .apply(&[Change::Read(Box::new(read(path)))], now)
            .unwrap();
    }

    fn kept(path: &Path, track: &str) -> bool {
        Reader::open(path)
            .unwrap()
            .stored(&item(track), 0)
            .unwrap()
            .is_some()
    }

    // nornheim: SOFT-81/AC5
    #[test]
    fn trimming_to_a_bound_removes_the_file_read_longest_ago() {
        let (_folder, path) = place();
        let (mut database, _) = Database::open(&path).unwrap();
        used_at(&mut database, "/music/first.flac", 1);
        used_at(&mut database, "/music/second.flac", 2);
        used_at(&mut database, "/music/third.flac", 3);

        database.trim(2).unwrap();

        assert_eq!(
            ["first", "second", "third"].map(|name| kept(&path, &format!("/music/{name}.flac"))),
            [false, true, true]
        );
    }

    // nornheim: SOFT-81/AC5
    #[test]
    fn file_used_since_it_was_read_outlasts_one_read_after_it() {
        let (_folder, path) = place();
        let (mut database, _) = Database::open(&path).unwrap();
        used_at(&mut database, "/music/first.flac", 1);
        used_at(&mut database, "/music/second.flac", 2);
        database
            .apply(&[Change::Used(item("/music/first.flac"))], 3)
            .unwrap();

        database.trim(1).unwrap();

        assert_eq!(
            ["first", "second"].map(|name| kept(&path, &format!("/music/{name}.flac"))),
            [true, false]
        );
    }

    // nornheim: SOFT-81/AC5
    #[test]
    fn trimming_to_a_bound_that_is_not_reached_keeps_every_file() {
        let (_folder, path) = place();
        let (mut database, _) = Database::open(&path).unwrap();
        used_at(&mut database, "/music/first.flac", 1);
        used_at(&mut database, "/music/second.flac", 2);

        database.trim(2).unwrap();

        assert_eq!(
            ["first", "second"].map(|name| kept(&path, &format!("/music/{name}.flac"))),
            [true, true]
        );
    }

    // nornheim: SOFT-81/AC3
    #[test]
    fn track_that_could_not_be_read_is_forgotten_when_failures_are() {
        let (_folder, path) = place();
        let (mut database, _) = Database::open(&path).unwrap();
        let failed = Stored {
            outcome: Err("no decoder handles this file".into()),
            ..read("/music/broken.flac")
        };
        store(&mut database, std::slice::from_ref(&failed));

        database.forget_failures().unwrap();

        let stored = Reader::open(&path)
            .unwrap()
            .stored(&failed.item, failed.subsong)
            .unwrap();
        assert_eq!(stored, None);
    }

    // nornheim: SOFT-81/AC3
    #[test]
    fn track_that_was_read_is_still_there_when_failures_are_forgotten() {
        let (_folder, path) = place();
        let (mut database, _) = Database::open(&path).unwrap();
        let record = read("/music/joga.flac");
        store(&mut database, std::slice::from_ref(&record));

        database.forget_failures().unwrap();

        let stored = Reader::open(&path)
            .unwrap()
            .stored(&record.item, record.subsong)
            .unwrap();
        assert_eq!(stored, Some(record));
    }
}
