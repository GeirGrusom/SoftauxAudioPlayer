//! The Library as the rest of the player uses it: requests in, events out.
//!
//! Nothing here waits for the disk on the caller's thread. A request
//! returns at once and is answered with a [`LibraryEvent`] carrying the
//! ticket it was made with.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use crate::cover::CoverImage;
use crate::database::writer::{Report, Writer};
use crate::folder::{self, FolderListing};
use crate::metadata::TrackMetadata;
use crate::playlist::{self, EntryStatus, Playlist, PlaylistEntry, PlaylistStore, StoreError};
use crate::reading::{METADATA_CACHED, Priority, ReadEvent, Reader, Unavailable, WORKERS};
use crate::resolve::{self, Unplayable};
use crate::scan::{Progress, SETTLE, ScanEvent, Scanner, Trust};
use crate::source::local::{self, LocalSource};
use crate::sources::{self, Extensions};
use crate::tags::TagSource;
use crate::track::TrackRef;

/// What the Library answers with.
#[derive(Debug, Clone, PartialEq)]
pub enum LibraryEvent {
    /// A track's metadata, or why there is none.
    Metadata {
        ticket: u64,
        track: TrackRef,
        result: Result<Arc<TrackMetadata>, Unavailable>,
    },
    /// The picture for a track scaled to the size asked for, `None` when
    /// the track has no picture, or why it could not be looked for.
    CoverArt {
        ticket: u64,
        track: TrackRef,
        size: u32,
        result: Result<Option<Arc<CoverImage>>, Unavailable>,
    },
    /// Tracks found in sources, in play order. Several of these may answer
    /// one request; the last has `done` set.
    Expanded {
        ticket: u64,
        tracks: Vec<TrackRef>,
        done: bool,
    },
    /// Whether a track can be played, and where it is.
    Resolved {
        ticket: u64,
        result: Result<TrackRef, Unplayable>,
    },
    /// The names of the player's own playlists.
    Playlists {
        ticket: u64,
        result: Result<Vec<String>, String>,
    },
    /// A playlist that was asked for, and for each of its entries whether
    /// it can be played as far as can be told without playing it.
    PlaylistLoaded {
        ticket: u64,
        result: Result<(Playlist, Vec<EntryStatus>), String>,
    },
    /// The outcome of saving, renaming or deleting a playlist.
    PlaylistChanged {
        ticket: u64,
        result: Result<(), String>,
    },
    /// What a folder holds, or why it could not be read.
    FolderListed {
        ticket: u64,
        folder: PathBuf,
        result: Result<FolderListing, String>,
    },
    /// How the library's database was found when the Library started, or
    /// that it cannot be used. Sent of the Library's own accord. Without a
    /// database the Library reads tags from the files as they are asked
    /// for, and keeps them in memory only.
    Database(Report),
    /// A music folder was looked at, and whether it could be read. What
    /// was found in one that could not is kept as it was. Sent of the
    /// Library's own accord.
    MusicFolder { folder: PathBuf, available: bool },
    /// What the scan of the music folders is doing. Sent of the Library's
    /// own accord.
    Scan(Progress),
}

/// Where the Library's answers go. Called on the Library's workers.
pub type EventSink = Arc<dyn Fn(LibraryEvent) + Send + Sync>;

/// Gives the extensions the enabled decoders list, as they are now.
pub type ExtensionSource = Arc<dyn Fn() -> Extensions + Send + Sync>;

enum ScanRequest {
    /// These are the music folders, all of them.
    Folders(Vec<PathBuf>),
    /// Look through the music folders again.
    Again,
}

enum WalkRequest {
    Expand {
        ticket: u64,
        sources: Vec<PathBuf>,
    },
    List {
        ticket: u64,
        folder: PathBuf,
    },
    Playlist {
        ticket: u64,
        request: PlaylistRequest,
    },
}

/// Something to do with a playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaylistRequest {
    /// List the player's own playlists.
    List,
    /// Load one of the player's own playlists, by name.
    Load(String),
    /// Load a playlist file from anywhere.
    LoadFile(PathBuf),
    /// Save one of the player's own playlists under a name.
    Save {
        name: String,
        playlist: Playlist,
    },
    /// Save a playlist to a file anywhere, with the tracks under its
    /// folder written relative to it.
    SaveFile {
        path: PathBuf,
        playlist: Playlist,
    },
    Rename {
        name: String,
        new_name: String,
    },
    Delete(String),
}

/// Looks at the disk for each entry's file, here on the worker, so that
/// whoever shows the playlist does not have to.
fn with_statuses(playlist: Playlist) -> (Playlist, Vec<EntryStatus>) {
    let statuses = playlist.entries().map(PlaylistEntry::status).collect();
    (playlist, statuses)
}

fn carry_out(store: &PlaylistStore, ticket: u64, request: PlaylistRequest) -> LibraryEvent {
    let changed = |result: Result<(), String>| LibraryEvent::PlaylistChanged { ticket, result };
    let text = |error: StoreError| error.to_string();
    match request {
        PlaylistRequest::List => LibraryEvent::Playlists {
            ticket,
            result: store.list().map_err(text),
        },
        PlaylistRequest::Load(name) => LibraryEvent::PlaylistLoaded {
            ticket,
            result: store.load(&name).map(with_statuses).map_err(text),
        },
        PlaylistRequest::LoadFile(path) => LibraryEvent::PlaylistLoaded {
            ticket,
            result: playlist::load(&path)
                .map(with_statuses)
                .map_err(|error| error.to_string()),
        },
        PlaylistRequest::Save { name, playlist } => {
            changed(store.save(&name, &playlist).map_err(text))
        }
        PlaylistRequest::SaveFile { path, playlist } => {
            changed(playlist::save(&path, &playlist, true).map_err(|error| error.to_string()))
        }
        PlaylistRequest::Rename { name, new_name } => {
            changed(store.rename(&name, &new_name).map_err(text))
        }
        PlaylistRequest::Delete(name) => changed(store.delete(&name).map_err(text)),
    }
}

/// The Library's workers. Dropping it lets them finish what they are doing
/// and end.
pub struct Library {
    walks: Sender<WalkRequest>,
    resolves: Sender<(u64, TrackRef)>,
    /// The expand requests that are no longer wanted.
    cancelled: Arc<Mutex<HashSet<u64>>>,
    /// Set while the request being walked is cancelled.
    stop_current: Arc<(Mutex<Option<u64>>, AtomicBool)>,
    reader: Reader,
    scans: Sender<ScanRequest>,
}

impl Library {
    /// Starts the workers: one that walks folders, one that looks at single
    /// files, so that resolving a track never waits behind a walk, and a
    /// few that read tags and pictures through `tags`.
    /// The player's own playlists are kept in `playlists`, and the
    /// library's database is the file `database`, which is opened, or made,
    /// on a thread of its own and answered for with a
    /// [`LibraryEvent::Database`].
    pub fn start(
        extensions: ExtensionSource,
        tags: Arc<dyn TagSource>,
        playlists: PathBuf,
        database: PathBuf,
        events: EventSink,
    ) -> Self {
        let store = PlaylistStore::new(playlists);
        let database = {
            let events = Arc::clone(&events);
            Arc::new(Writer::start(database, move |report| {
                events(LibraryEvent::Database(report));
            }))
        };
        let reader = {
            let events = Arc::clone(&events);
            Reader::start(
                Arc::clone(&tags),
                move |event| {
                    events(match event {
                        ReadEvent::Metadata {
                            ticket,
                            track,
                            result,
                        } => LibraryEvent::Metadata {
                            ticket,
                            track,
                            result,
                        },
                        ReadEvent::CoverArt {
                            ticket,
                            track,
                            size,
                            result,
                        } => LibraryEvent::CoverArt {
                            ticket,
                            track,
                            size,
                            result,
                        },
                    });
                },
                WORKERS,
                METADATA_CACHED,
                Some(Arc::clone(&database)),
            )
        };
        let (scans, scan_inbox) = mpsc::channel::<ScanRequest>();
        {
            let events = Arc::clone(&events);
            let mut scanner = Scanner::new(
                Arc::new(LocalSource::new(Arc::clone(&tags), Arc::clone(&extensions))),
                database,
                Arc::new(reader.idle()),
                Arc::new(move |event| {
                    events(match event {
                        ScanEvent::Root { root, available } => LibraryEvent::MusicFolder {
                            folder: local::folder(&root.container),
                            available,
                        },
                        ScanEvent::Progress(progress) => LibraryEvent::Scan(progress),
                    });
                }),
            );
            // Ends when the Library, and with it the sender, is dropped.
            let _scanner = thread::Builder::new()
                .name("library-scan".into())
                .spawn(move || {
                    loop {
                        // While something is waiting to be looked at
                        // again, a request is waited for no longer than
                        // that takes.
                        let request = if scanner.has_unsettled() {
                            match scan_inbox.recv_timeout(SETTLE) {
                                Ok(request) => Some(request),
                                Err(RecvTimeoutError::Timeout) => None,
                                Err(RecvTimeoutError::Disconnected) => return,
                            }
                        } else {
                            match scan_inbox.recv() {
                                Ok(request) => Some(request),
                                Err(_) => return,
                            }
                        };
                        match request {
                            Some(ScanRequest::Folders(folders)) => scanner.set_roots(
                                folders
                                    .iter()
                                    .map(|folder| local::container(folder))
                                    .collect(),
                            ),
                            Some(ScanRequest::Again) => scanner.scan_all(Trust::Settled),
                            None => scanner.look_again(),
                        }
                    }
                });
        }
        let (walks, walk_inbox) = mpsc::channel::<WalkRequest>();
        let (resolves, resolve_inbox) = mpsc::channel::<(u64, TrackRef)>();
        let cancelled = Arc::new(Mutex::new(HashSet::new()));
        let stop_current = Arc::new((Mutex::new(None), AtomicBool::new(false)));

        {
            let events = Arc::clone(&events);
            let cancelled = Arc::clone(&cancelled);
            let stop_current = Arc::clone(&stop_current);
            // The workers end when the Library, and with it the senders, is
            // dropped.
            let _walker = thread::Builder::new()
                .name("library-walk".into())
                .spawn(move || {
                    for request in walk_inbox {
                        match request {
                            WalkRequest::Expand { ticket, sources } => {
                                let (current, stop) = &*stop_current;
                                let already = {
                                    let mut cancelled =
                                        cancelled.lock().unwrap_or_else(PoisonError::into_inner);
                                    *current.lock().unwrap_or_else(PoisonError::into_inner) =
                                        Some(ticket);
                                    stop.store(false, Relaxed);
                                    cancelled.remove(&ticket)
                                };
                                if !already {
                                    sources::expand(&sources, &extensions(), stop, |tracks| {
                                        events(LibraryEvent::Expanded {
                                            ticket,
                                            tracks,
                                            done: false,
                                        });
                                    });
                                }
                                *current.lock().unwrap_or_else(PoisonError::into_inner) = None;
                                if !already && !stop.load(Relaxed) {
                                    events(LibraryEvent::Expanded {
                                        ticket,
                                        tracks: Vec::new(),
                                        done: true,
                                    });
                                }
                            }
                            WalkRequest::Playlist { ticket, request } => {
                                events(carry_out(&store, ticket, request));
                            }
                            WalkRequest::List { ticket, folder } => {
                                let result = folder::list(&folder, &extensions());
                                events(LibraryEvent::FolderListed {
                                    ticket,
                                    folder,
                                    result,
                                });
                            }
                        }
                    }
                });
        }
        let _resolver = thread::Builder::new()
            .name("library-resolve".into())
            .spawn(move || {
                for (ticket, track) in resolve_inbox {
                    events(LibraryEvent::Resolved {
                        ticket,
                        result: resolve::resolve(&track),
                    });
                }
            });

        Self {
            walks,
            resolves,
            cancelled,
            stop_current,
            reader,
            scans,
        }
    }

    /// Makes these the listener's music folders, all of them. A folder that
    /// was not one before is scanned, and what was found in one that is no
    /// longer one leaves the library. Answered, as the scan goes, with
    /// [`LibraryEvent::MusicFolder`] and [`LibraryEvent::Scan`].
    pub fn set_music_folders(&self, folders: Vec<PathBuf>) {
        let _ = self.scans.send(ScanRequest::Folders(folders));
    }

    /// Asks for the music folders to be looked through again. What is new
    /// or has changed is read once a second look finds it the same, since
    /// it may be in the middle of being written.
    pub fn scan_music_folders(&self) {
        let _ = self.scans.send(ScanRequest::Again);
    }

    /// Asks for the tracks in files and folders. Answered with one or more
    /// [`LibraryEvent::Expanded`].
    pub fn expand(&self, ticket: u64, sources: Vec<PathBuf>) {
        let _ = self.walks.send(WalkRequest::Expand { ticket, sources });
    }

    /// The tracks asked for with `ticket` are no longer wanted. A walk that
    /// is under way stops, and no more events carry the ticket once this
    /// has taken effect.
    pub fn cancel(&self, ticket: u64) {
        let (current, stop) = &*self.stop_current;
        let mut cancelled = self
            .cancelled
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *current.lock().unwrap_or_else(PoisonError::into_inner) == Some(ticket) {
            stop.store(true, Relaxed);
        } else {
            cancelled.insert(ticket);
        }
    }

    /// Asks whether a track can be played. Answered with
    /// [`LibraryEvent::Resolved`].
    pub fn resolve(&self, ticket: u64, track: TrackRef) {
        let _ = self.resolves.send((ticket, track));
    }

    /// Asks for a track's metadata. Returns at once; answered with
    /// [`LibraryEvent::Metadata`].
    pub fn request_metadata(&self, ticket: u64, track: TrackRef, priority: Priority) {
        self.reader.request_metadata(ticket, track, priority);
    }

    /// Asks for the picture for a track, scaled to fit a square of `size`
    /// pixels. Answered with [`LibraryEvent::CoverArt`].
    pub fn request_cover_art(&self, ticket: u64, track: TrackRef, size: u32, priority: Priority) {
        self.reader.request_cover_art(ticket, track, size, priority);
    }

    /// The metadata or picture asked for with `ticket` is no longer wanted.
    /// A request that has not been started is answered as cancelled.
    pub fn cancel_read(&self, ticket: u64) {
        self.reader.cancel(ticket);
    }

    /// Asks for something to be done with a playlist. Answered with
    /// [`LibraryEvent::Playlists`], [`LibraryEvent::PlaylistLoaded`] or
    /// [`LibraryEvent::PlaylistChanged`], whichever fits the request.
    pub fn playlist(&self, ticket: u64, request: PlaylistRequest) {
        let _ = self.walks.send(WalkRequest::Playlist { ticket, request });
    }

    /// Asks what a folder holds, as it is now. Answered with
    /// [`LibraryEvent::FolderListed`].
    pub fn list_folder(&self, ticket: u64, folder: PathBuf) {
        let _ = self.walks.send(WalkRequest::List { ticket, folder });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;
    use crate::database::{self, DatabaseError, Opened, Unreadable};
    use crate::tags::{RawMetadata, RawPicture};

    /// A source of tags for files that have none.
    struct NoTags;

    impl TagSource for NoTags {
        fn metadata(&self, _track: &TrackRef) -> Result<RawMetadata, String> {
            Ok(RawMetadata {
                tags: vec![("title".into(), "Untitled".into())],
                ..RawMetadata::default()
            })
        }

        fn pictures(&self, _track: &TrackRef) -> Result<Vec<RawPicture>, String> {
            Ok(Vec::new())
        }
    }

    fn library() -> (Library, Receiver<LibraryEvent>) {
        // The folder outlives the test; the system clears it away.
        let playlists = TempDir::new().unwrap().keep();
        library_with_playlists(&playlists)
    }

    /// A Library that keeps its files in `folder`. What it says about its
    /// database is left out of the events, for the tests that are about
    /// something else.
    fn library_with_playlists(folder: &std::path::Path) -> (Library, Receiver<LibraryEvent>) {
        let (sender, events) = mpsc::channel();
        let sender = Mutex::new(sender);
        let library = Library::start(
            Arc::new(|| Extensions::new(["flac"])),
            Arc::new(NoTags),
            folder.join("playlists"),
            folder.join(database::FILE_NAME),
            Arc::new(move |event| {
                if !matches!(event, LibraryEvent::Database(_)) {
                    let _ = sender.lock().unwrap().send(event);
                }
            }),
        );
        (library, events)
    }

    /// A Library whose database is the file `database`, with every event.
    fn library_with_database(database: &std::path::Path) -> (Library, Receiver<LibraryEvent>) {
        let (sender, events) = mpsc::channel();
        let sender = Mutex::new(sender);
        let library = Library::start(
            Arc::new(|| Extensions::new(["flac"])),
            Arc::new(NoTags),
            database.with_file_name("playlists"),
            database.to_owned(),
            Arc::new(move |event| {
                let _ = sender.lock().unwrap().send(event);
            }),
        );
        (library, events)
    }

    fn music(files: usize) -> TempDir {
        let directory = TempDir::new().unwrap();
        for number in 0..files {
            std::fs::write(directory.path().join(format!("{number}.flac")), b"").unwrap();
        }
        directory
    }

    fn next(events: &Receiver<LibraryEvent>) -> LibraryEvent {
        events
            .recv_timeout(Duration::from_secs(10))
            .expect("an event")
    }

    // nornheim: SOFT-24/AC2
    #[test]
    fn expand_is_answered_with_the_tracks_and_then_that_it_is_done() {
        let directory = music(2);
        let (library, events) = library();

        library.expand(7, vec![directory.path().to_owned()]);

        let path = |name: &str| TrackRef::file(directory.path().join(name));
        assert_eq!(
            [next(&events), next(&events)],
            [
                LibraryEvent::Expanded {
                    ticket: 7,
                    tracks: vec![path("0.flac"), path("1.flac")],
                    done: false,
                },
                LibraryEvent::Expanded {
                    ticket: 7,
                    tracks: Vec::new(),
                    done: true,
                },
            ]
        );
    }

    // nornheim: SOFT-24/AC2
    #[test]
    fn request_cancelled_before_it_is_started_is_answered_with_nothing() {
        let directory = music(2);
        let (library, events) = library();
        library.cancel(1);

        library.expand(1, vec![directory.path().to_owned()]);
        library.expand(2, Vec::new());

        // The next event is the answer to the second request.
        assert_eq!(
            next(&events),
            LibraryEvent::Expanded {
                ticket: 2,
                tracks: Vec::new(),
                done: true,
            }
        );
    }

    // nornheim: SOFT-24/AC6
    #[test]
    fn resolve_is_answered_with_the_track_when_its_file_is_there() {
        let directory = music(1);
        let (library, events) = library();
        let track = TrackRef::file(directory.path().join("0.flac"));

        library.resolve(3, track.clone());

        assert_eq!(
            next(&events),
            LibraryEvent::Resolved {
                ticket: 3,
                result: Ok(track),
            }
        );
    }

    // nornheim: SOFT-24/AC6
    #[test]
    fn resolve_is_answered_with_the_reason_when_the_file_is_gone() {
        let directory = music(0);
        let (library, events) = library();

        library.resolve(3, TrackRef::file(directory.path().join("gone.flac")));

        assert_eq!(
            next(&events),
            LibraryEvent::Resolved {
                ticket: 3,
                result: Err(Unplayable::Missing),
            }
        );
    }

    // nornheim: SOFT-25/AC9
    #[test]
    fn metadata_request_is_answered_with_an_event_carrying_the_metadata() {
        let directory = music(1);
        let (library, events) = library();
        let track = TrackRef::file(directory.path().join("0.flac"));

        library.request_metadata(4, track.clone(), Priority::Visible);

        let LibraryEvent::Metadata {
            ticket,
            track: answered,
            result,
        } = next(&events)
        else {
            panic!("the event was not metadata");
        };
        assert_eq!(
            (ticket, answered, result.unwrap().title.clone()),
            (4, track, Some("Untitled".to_owned()))
        );
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn cover_art_request_for_a_track_without_a_picture_is_answered_with_none() {
        let directory = music(1);
        let (library, events) = library();
        let track = TrackRef::file(directory.path().join("0.flac"));

        library.request_cover_art(5, track.clone(), 64, Priority::Visible);

        assert_eq!(
            next(&events),
            LibraryEvent::CoverArt {
                ticket: 5,
                track,
                size: 64,
                result: Ok(None),
            }
        );
    }

    // nornheim: SOFT-26/AC1
    #[test]
    fn saved_playlist_is_answered_as_saved_and_then_listed_by_name() {
        let (library, events) = library();
        library.playlist(
            1,
            PlaylistRequest::Save {
                name: "Mix".into(),
                playlist: Playlist::of_tracks([TrackRef::file("/music/a.flac")]),
            },
        );

        library.playlist(2, PlaylistRequest::List);

        assert_eq!(
            [next(&events), next(&events)],
            [
                LibraryEvent::PlaylistChanged {
                    ticket: 1,
                    result: Ok(()),
                },
                LibraryEvent::Playlists {
                    ticket: 2,
                    result: Ok(vec!["Mix".to_owned()]),
                },
            ]
        );
    }

    // nornheim: SOFT-26/AC1
    #[test]
    fn loading_a_saved_playlist_is_answered_with_its_tracks() {
        let (library, events) = library();
        let playlist = Playlist::of_tracks([TrackRef::file("/music/a.flac")]);
        library.playlist(
            1,
            PlaylistRequest::Save {
                name: "Mix".into(),
                playlist: playlist.clone(),
            },
        );
        next(&events);

        library.playlist(2, PlaylistRequest::Load("Mix".into()));

        assert_eq!(
            next(&events),
            LibraryEvent::PlaylistLoaded {
                ticket: 2,
                result: Ok((playlist, vec![EntryStatus::Missing])),
            }
        );
    }

    // nornheim: SOFT-26/AC1
    #[test]
    fn deleting_a_playlist_that_is_not_there_is_answered_with_the_reason() {
        let (library, events) = library();

        library.playlist(3, PlaylistRequest::Delete("Nope".into()));

        assert_eq!(
            next(&events),
            LibraryEvent::PlaylistChanged {
                ticket: 3,
                result: Err("there is no playlist named `Nope`".into()),
            }
        );
    }

    // nornheim: SOFT-26/AC3
    #[test]
    fn playlist_saved_to_a_file_elsewhere_holds_paths_relative_to_its_folder() {
        let directory = music(1);
        let (library, events) = library();
        let path = directory.path().join("mix.m3u8");

        library.playlist(
            4,
            PlaylistRequest::SaveFile {
                path: path.clone(),
                playlist: Playlist::of_tracks([TrackRef::file(directory.path().join("0.flac"))]),
            },
        );
        next(&events);

        assert_eq!(std::fs::read_to_string(path).unwrap(), "#EXTM3U\n0.flac\n");
    }

    // nornheim: SOFT-24/AC7
    #[test]
    fn list_folder_is_answered_with_what_the_folder_holds() {
        let directory = music(1);
        let (library, events) = library();

        library.list_folder(9, directory.path().to_owned());

        assert_eq!(
            next(&events),
            LibraryEvent::FolderListed {
                ticket: 9,
                folder: directory.path().to_owned(),
                result: Ok(FolderListing {
                    folders: Vec::new(),
                    files: vec![directory.path().join("0.flac")],
                }),
            }
        );
    }

    // nornheim: SOFT-80/AC1
    #[test]
    fn library_started_where_there_is_no_database_says_that_it_made_one() {
        let folder = TempDir::new().unwrap();

        let (_library, events) = library_with_database(&folder.path().join("library.db"));

        assert_eq!(
            next(&events),
            LibraryEvent::Database(Report::Opened(Opened::Made))
        );
    }

    // nornheim: SOFT-80/AC1
    #[test]
    fn library_started_a_second_time_says_that_it_found_its_database() {
        let folder = TempDir::new().unwrap();
        let path = folder.path().join("library.db");
        {
            let (_library, events) = library_with_database(&path);
            next(&events);
        }

        let (_library, events) = library_with_database(&path);

        assert_eq!(
            next(&events),
            LibraryEvent::Database(Report::Opened(Opened::Existing))
        );
    }

    // nornheim: SOFT-80/AC3
    #[test]
    fn library_whose_database_has_a_newer_layout_says_that_it_made_a_new_one_and_where_the_old_is()
    {
        let folder = TempDir::new().unwrap();
        let path = folder.path().join("library.db");
        database::tests::with_layout(&path, database::LAYOUT_VERSION + 1);

        let (_library, events) = library_with_database(&path);

        assert_eq!(
            next(&events),
            LibraryEvent::Database(Report::Opened(Opened::Remade {
                why: Unreadable::Layout {
                    found: database::LAYOUT_VERSION + 1
                },
                moved_to: folder.path().join("library.db.aside"),
            }))
        );
    }

    // nornheim: SOFT-80/AC4
    #[test]
    fn library_whose_database_is_not_one_says_that_it_made_a_new_one_for_damage() {
        let folder = TempDir::new().unwrap();
        let path = folder.path().join("library.db");
        std::fs::write(&path, b"not a database ".repeat(64)).unwrap();

        let (_library, events) = library_with_database(&path);

        let event = next(&events);
        assert!(
            matches!(
                &event,
                LibraryEvent::Database(Report::Opened(Opened::Remade {
                    why: Unreadable::Damaged(_),
                    moved_to,
                })) if *moved_to == folder.path().join("library.db.aside")
            ),
            "{event:?}"
        );
    }

    // nornheim: SOFT-80/AC5
    #[test]
    fn library_whose_database_cannot_be_made_says_that_it_has_none_and_why() {
        let folder = TempDir::new().unwrap();
        let in_the_way = folder.path().join("data");
        std::fs::write(&in_the_way, b"a file where the folder should be").unwrap();

        let (_library, events) = library_with_database(&in_the_way.join("library.db"));

        let event = next(&events);
        assert!(
            matches!(
                &event,
                LibraryEvent::Database(Report::Failed(DatabaseError::Folder { folder, .. }))
                    if *folder == in_the_way
            ),
            "{event:?}"
        );
    }

    // nornheim: SOFT-80/AC5
    #[test]
    fn metadata_request_to_a_library_without_a_database_is_answered_from_the_file() {
        let folder = TempDir::new().unwrap();
        let in_the_way = folder.path().join("data");
        std::fs::write(&in_the_way, b"a file where the folder should be").unwrap();
        let directory = music(1);
        let (library, events) = library_with_database(&in_the_way.join("library.db"));
        next(&events);
        let track = TrackRef::file(directory.path().join("0.flac"));

        library.request_metadata(7, track, Priority::Visible);

        let LibraryEvent::Metadata { result, .. } = next(&events) else {
            panic!("the answer was not metadata");
        };
        assert_eq!(result.unwrap().title.as_deref(), Some("Untitled"));
    }

    /// Waits for the scan to say that it is idle, and gives what the
    /// Library said about music folders until then.
    fn until_idle(events: &Receiver<LibraryEvent>) -> Vec<(PathBuf, bool)> {
        let mut folders = Vec::new();
        loop {
            match next(events) {
                LibraryEvent::Scan(Progress::Idle) => return folders,
                LibraryEvent::MusicFolder { folder, available } => {
                    folders.push((folder, available));
                }
                _ => {}
            }
        }
    }

    fn title_stored(database: &std::path::Path, file: &std::path::Path) -> Option<String> {
        crate::database::Reader::open(database)
            .unwrap()
            .stored(&local::item(file), 0)
            .unwrap()
            .and_then(|stored| stored.outcome.ok())
            .and_then(|metadata| metadata.title)
    }

    // nornheim: SOFT-83/AC1
    #[test]
    fn file_in_a_music_folder_is_in_the_database_with_its_tags_once_the_scan_is_idle() {
        let folder = TempDir::new().unwrap();
        let directory = music(2);
        let database = folder.path().join("library.db");
        let (library, events) = library_with_database(&database);

        library.set_music_folders(vec![directory.path().to_owned()]);
        until_idle(&events);

        // The reading is done when the scan is idle; the writing follows.
        drop(library);
        let title = (0..100).find_map(|_| {
            std::thread::sleep(Duration::from_millis(20));
            title_stored(&database, &directory.path().join("1.flac"))
        });
        assert_eq!(title.as_deref(), Some("Untitled"));
    }

    // nornheim: SOFT-83/AC5
    #[test]
    fn music_folder_that_is_there_is_answered_for_as_available() {
        let folder = TempDir::new().unwrap();
        let directory = music(1);
        let (library, events) = library_with_database(&folder.path().join("library.db"));

        library.set_music_folders(vec![directory.path().to_owned()]);

        assert_eq!(until_idle(&events), [(directory.path().to_owned(), true)]);
    }

    // nornheim: SOFT-83/AC5
    #[test]
    fn music_folder_that_is_not_there_is_answered_for_as_not_available() {
        let folder = TempDir::new().unwrap();
        let gone = folder.path().join("not plugged in");
        let (library, events) = library_with_database(&folder.path().join("library.db"));

        library.set_music_folders(vec![gone.clone()]);

        assert_eq!(until_idle(&events), [(gone, false)]);
    }
}
