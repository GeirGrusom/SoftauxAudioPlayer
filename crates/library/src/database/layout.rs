//! The tables of the library's database, and the number that says which
//! tables a database file has.

use rusqlite::Connection;

/// The layout this version of the player reads and writes. It is kept in
/// the database's `user_version`, which is 0 in a file SQLite has only just
/// made. Raise it with every change to [`TABLES`].
pub const VERSION: u32 = 2;

/// A file is found by its folder and name, kept as the bytes the operating
/// system gives. Its size and time are what they were when it was read, and
/// say whether what is kept of it still holds.
///
/// A track is one piece of a file. One that could not be read has the
/// reason in `failure` and nothing else, so that it is not read again while
/// the player runs unless the file changes.
const TABLES: &str = "
CREATE TABLE files (
    id INTEGER PRIMARY KEY,
    folder BLOB NOT NULL,
    name BLOB NOT NULL,
    size INTEGER NOT NULL,
    -- Nanoseconds since 1970, or NULL where the file system gives no time.
    modified INTEGER,
    -- Seconds since 1970, when something of the file was last read or asked
    -- for. The files asked for longest ago are the first to go.
    last_used INTEGER NOT NULL,
    UNIQUE (folder, name)
) STRICT;

CREATE INDEX files_by_last_use ON files (last_used);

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
    UNIQUE (file, subsong)
) STRICT;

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
