//! The tables of the library's database, and the number that says which
//! tables a database file has.

use rusqlite::Connection;

/// The layout this version of the player reads and writes. It is kept in
/// the database's `user_version`, which is 0 in a file SQLite has only just
/// made. Raise it with every change to [`TABLES`].
pub const VERSION: u32 = 6;

/// A file is an item of a source, found by the source, the container the
/// item is in and its id there, all kept as the source gave them. For the
/// local source the container is a folder and the id a file's name in it.
/// Its stamp is what it was when it was read, and says whether what is kept
/// of it still holds.
///
/// A track is one piece of a file. One that could not be read has the
/// reason in `failure` and nothing else, so that it is not read again while
/// the player runs unless the file changes.
///
/// A root is a container the listener has named: a music folder. A file
/// found under one belongs to it, and goes when the root does. A file with
/// no root is one the queue or a playlist played from elsewhere.
const TABLES: &str = "
CREATE TABLE roots (
    id INTEGER PRIMARY KEY,
    source TEXT NOT NULL,
    container BLOB NOT NULL,
    -- Whether the root could be listed when it was last looked at. What is
    -- under one that could not is kept, and shown as not available.
    available INTEGER NOT NULL DEFAULT 1,
    UNIQUE (source, container)
) STRICT;

CREATE TABLE files (
    id INTEGER PRIMARY KEY,
    source TEXT NOT NULL,
    container BLOB NOT NULL,
    item BLOB NOT NULL,
    stamp BLOB NOT NULL,
    root INTEGER REFERENCES roots (id) ON DELETE CASCADE,
    -- Seconds since 1970, when something of the file was last read or asked
    -- for. The files asked for longest ago are the first to go.
    last_used INTEGER NOT NULL,
    UNIQUE (source, container, item)
) STRICT;

CREATE INDEX files_by_last_use ON files (last_used);
CREATE INDEX files_by_root ON files (root, container);

CREATE TABLE tracks (
    id INTEGER PRIMARY KEY,
    file INTEGER NOT NULL REFERENCES files (id) ON DELETE CASCADE,
    subsong INTEGER NOT NULL,
    failure TEXT,
    title TEXT,
    artist TEXT,
    album TEXT,
    album_artist TEXT,
    track_number INTEGER,
    track_total INTEGER,
    disc_number INTEGER,
    disc_total INTEGER,
    date TEXT,
    genre TEXT,
    comment TEXT,
    track_gain REAL,
    track_peak REAL,
    album_gain REAL,
    album_peak REAL,
    duration INTEGER,
    format_name TEXT NOT NULL DEFAULT '',
    sample_rate INTEGER NOT NULL DEFAULT 0,
    bits_per_sample INTEGER,
    bit_rate INTEGER,
    lossless INTEGER NOT NULL DEFAULT 0,
    subsongs INTEGER NOT NULL DEFAULT 0,
    -- The names as they are compared for being the same name, every letter
    -- the letter it is: see `fold` in the fold module. NULL where the name
    -- is not there or folds to nothing.
    artist_folded TEXT,
    album_folded TEXT,
    album_artist_folded TEXT,
    genre_folded TEXT,
    -- The artist the track is listed under, folded: its album artist, or
    -- its artist, or the one for compilations, and the empty text for a
    -- track with neither. NULL for a track that is not in the library: one
    -- under no root, or one that could not be read. Worked out for all the
    -- tracks of a container whenever one of them changes.
    filed_under TEXT,
    -- `filed_under` in plain letters, which is what artists are put in
    -- order by: see `plain` in the fold module. For a track with no artist
    -- it is the last character there is, which puts those after the rest.
    filed_sort TEXT,
    -- The title, artist, album, album artist and genre as they are
    -- compared, with a space between and at both ends. A word that is
    -- found here was typed with the letters the track has.
    words_folded TEXT,
    UNIQUE (file, subsong)
) STRICT;

-- The library's views go by these alone. They hold the tracks that are in
-- the library and no others.
CREATE INDEX tracks_by_album ON tracks (filed_under, album_folded, disc_number, track_number)
    WHERE filed_under IS NOT NULL;
CREATE INDEX tracks_by_genre ON tracks (genre_folded)
    WHERE filed_under IS NOT NULL AND genre_folded IS NOT NULL;
-- The artists in the order they are shown, each with its albums, so that
-- a page of them is read off the index and no further.
CREATE INDEX tracks_by_artist_order ON tracks (filed_sort, filed_under, album_folded)
    WHERE filed_under IS NOT NULL;

-- What search finds by: the names of every track in the library, in plain
-- letters, under the track's id. `listed` is the artist the track is
-- listed under, and `words` the track's `words_folded`, kept here so that
-- putting what is found in order needs nothing but this table. The names
-- are folded before they come here, so the index is told to leave them as
-- they are. A container's rows are made anew whenever its tracks are put
-- under their artists.
CREATE VIRTUAL TABLE search USING fts5 (
    title, artist, album, album_artist, genre, listed, words UNINDEXED,
    tokenize = 'unicode61 remove_diacritics 0'
);

-- A track goes in many ways: by itself, with its file, with its root.
CREATE TRIGGER tracks_gone AFTER DELETE ON tracks BEGIN
    DELETE FROM search WHERE rowid = old.id;
END;

CREATE TABLE other_tags (
    track INTEGER NOT NULL REFERENCES tracks (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (track, position)
) STRICT, WITHOUT ROWID;
";

/// The layout the database says it has.
pub fn version(connection: &Connection) -> rusqlite::Result<u32> {
    connection.pragma_query_value(None, "user_version", |row| row.get(0))
}

/// Makes the tables in a database that has none, and marks it with
/// [`VERSION`]. All of it or none of it.
pub fn make(connection: &mut Connection) -> rusqlite::Result<()> {
    let transaction = connection.transaction()?;
    transaction.execute_batch(TABLES)?;
    transaction.pragma_update(None, "user_version", VERSION)?;
    transaction.commit()
}

/// Brings a database with an older layout up to [`VERSION`], where there is
/// a way to. `false` when there is none, and the database has to be made
/// again from the files.
///
/// There is no older layout yet. When there is, this is where the steps go,
/// one for each version left behind.
pub fn bring_up_to_date(_connection: &mut Connection, _from: u32) -> rusqlite::Result<bool> {
    Ok(false)
}
