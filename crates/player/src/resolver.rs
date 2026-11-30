//! Finding out what is on disk, off the control thread.
//!
//! A stand-in for the Library, which takes this over (SOFT-24). Looking at a
//! file can take seconds on a network share or a sleeping disk, and walking a
//! folder longer, so both are done on a worker and the answers are sent to
//! the control thread as messages.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use softaux_playback_core::control::Message;
use softaux_playback_core::ports::{Expanded, LibraryPort, Resolved};
use softaux_playback_core::state::TrackRef;

/// How many tracks are sent to the control thread at a time while a folder
/// is walked.
const BATCH: usize = 64;

enum Request {
    Resolve(u64, TrackRef),
    Expand(u64, Vec<PathBuf>),
}

pub struct FileResolver {
    requests: Sender<Request>,
    /// The expand requests that are no longer wanted.
    cancelled: Arc<Mutex<HashSet<u64>>>,
}

/// Sends the tracks of one expand request in batches.
struct Batches<'a> {
    ticket: u64,
    answers: &'a Sender<Message>,
    cancelled: &'a Mutex<HashSet<u64>>,
    tracks: Vec<TrackRef>,
}

impl Batches<'_> {
    fn is_cancelled(&self) -> bool {
        self.cancelled
            .lock()
            .is_ok_and(|cancelled| cancelled.contains(&self.ticket))
    }

    fn send(&mut self, done: bool) {
        let _ = self.answers.send(Message::Expanded(Expanded {
            ticket: self.ticket,
            tracks: std::mem::take(&mut self.tracks),
            done,
        }));
    }

    fn add(&mut self, path: PathBuf) {
        self.tracks.push(TrackRef::file(path));
        if self.tracks.len() >= BATCH {
            self.send(false);
        }
    }

    /// Adds the files in a folder and the folders in it, each in name order.
    fn walk(&mut self, folder: &Path) {
        if self.is_cancelled() {
            return;
        }
        let Ok(listing) = std::fs::read_dir(folder) else {
            return;
        };
        let mut paths: Vec<PathBuf> = listing.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                self.walk(&path);
            } else {
                self.add(path);
            }
        }
    }
}

impl FileResolver {
    /// Starts the worker. Answers go to `answers`, the control thread's inbox.
    pub fn start(answers: Sender<Message>) -> Self {
        let (requests, inbox) = mpsc::channel::<Request>();
        let cancelled = Arc::new(Mutex::new(HashSet::new()));
        let cancelled_for_worker = Arc::clone(&cancelled);
        // The worker ends when the resolver, and with it the sender, is dropped.
        let _worker = thread::Builder::new()
            .name("resolve".into())
            .spawn(move || {
                for request in inbox {
                    match request {
                        Request::Resolve(ticket, track) => {
                            let result = match std::fs::metadata(&track.path) {
                                Ok(metadata) if metadata.is_file() => Ok(track),
                                Ok(_) => Err("it is not a file".to_owned()),
                                Err(error) => Err(error.to_string()),
                            };
                            let _ = answers.send(Message::Resolved(Resolved { ticket, result }));
                        }
                        Request::Expand(ticket, sources) => {
                            let mut batches = Batches {
                                ticket,
                                answers: &answers,
                                cancelled: &cancelled_for_worker,
                                tracks: Vec::new(),
                            };
                            for source in sources {
                                if source.is_dir() {
                                    batches.walk(&source);
                                } else {
                                    // A file, or something that is not there:
                                    // playing it will say what is wrong.
                                    batches.add(source);
                                }
                            }
                            batches.send(true);
                        }
                    }
                }
            });
        Self {
            requests,
            cancelled,
        }
    }
}

impl LibraryPort for FileResolver {
    fn resolve(&mut self, ticket: u64, track: &TrackRef) {
        let _ = self.requests.send(Request::Resolve(ticket, track.clone()));
    }

    fn expand(&mut self, ticket: u64, sources: &[PathBuf]) {
        let _ = self
            .requests
            .send(Request::Expand(ticket, sources.to_vec()));
    }

    fn cancel(&mut self, ticket: u64) {
        if let Ok(mut cancelled) = self.cancelled.lock() {
            cancelled.insert(ticket);
        }
    }
}
