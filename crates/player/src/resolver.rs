//! Finding out whether a track's file is there, off the control thread.
//!
//! A stand-in for the Library, which takes this over (SOFT-24). Looking at a
//! file can take seconds on a network share or a sleeping disk, so it is done
//! on a worker and the answer is sent to the control thread as a message.

use std::sync::mpsc::{self, Sender};
use std::thread;

use softaux_playback_core::control::Message;
use softaux_playback_core::ports::{LibraryPort, Resolved};
use softaux_playback_core::state::TrackRef;

pub struct FileResolver {
    requests: Sender<(u64, TrackRef)>,
}

impl FileResolver {
    /// Starts the worker. Answers go to `answers`, the control thread's inbox.
    pub fn start(answers: Sender<Message>) -> Self {
        let (requests, inbox) = mpsc::channel::<(u64, TrackRef)>();
        // The worker ends when the resolver, and with it the sender, is dropped.
        let _worker = thread::Builder::new()
            .name("resolve".into())
            .spawn(move || {
                for (ticket, track) in inbox {
                    let result = match std::fs::metadata(&track.path) {
                        Ok(metadata) if metadata.is_file() => Ok(track),
                        Ok(_) => Err("it is not a file".to_owned()),
                        Err(error) => Err(error.to_string()),
                    };
                    if answers
                        .send(Message::Resolved(Resolved { ticket, result }))
                        .is_err()
                    {
                        return;
                    }
                }
            });
        Self { requests }
    }
}

impl LibraryPort for FileResolver {
    fn resolve(&mut self, ticket: u64, track: &TrackRef) {
        let _ = self.requests.send((ticket, track.clone()));
    }
}
