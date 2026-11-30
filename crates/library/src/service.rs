//! The Library as the rest of the player uses it: requests in, events out.
//!
//! Nothing here waits for the disk on the caller's thread. A request
//! returns at once and is answered with a [`LibraryEvent`] carrying the
//! ticket it was made with.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use crate::cover::CoverImage;
use crate::folder::{self, FolderListing};
use crate::metadata::TrackMetadata;
use crate::reading::{METADATA_CACHED, Priority, ReadEvent, Reader, Unavailable, WORKERS};
use crate::resolve::{self, Unplayable};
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
    /// What a folder holds, or why it could not be read.
    FolderListed {
        ticket: u64,
        folder: PathBuf,
        result: Result<FolderListing, String>,
    },
}

/// Where the Library's answers go. Called on the Library's workers.
pub type EventSink = Arc<dyn Fn(LibraryEvent) + Send + Sync>;

/// Gives the extensions the enabled decoders list, as they are now.
pub type ExtensionSource = Arc<dyn Fn() -> Extensions + Send + Sync>;

enum WalkRequest {
    Expand { ticket: u64, sources: Vec<PathBuf> },
    List { ticket: u64, folder: PathBuf },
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
}

impl Library {
    /// Starts the workers: one that walks folders, one that looks at single
    /// files, so that resolving a track never waits behind a walk, and a
    /// few that read tags and pictures through `tags`.
    pub fn start(extensions: ExtensionSource, tags: Arc<dyn TagSource>, events: EventSink) -> Self {
        let reader = {
            let events = Arc::clone(&events);
            Reader::start(
                tags,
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
            )
        };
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
        }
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
        let (sender, events) = mpsc::channel();
        let sender = Mutex::new(sender);
        let library = Library::start(
            Arc::new(|| Extensions::new(["flac"])),
            Arc::new(NoTags),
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
}
