//! Stand-ins for the Audio Engine and the Library, for tests.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};

use crate::core::{Command, Core};
use crate::ports::{EnginePort, EngineReport, EngineTrack, LibraryPort, Resolved};
use crate::state::{Change, EntryId, TrackRef};

/// An instruction the fake engine was given.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Play(EntryId),
    SetNext(Option<EntryId>),
    Pause,
    Resume,
    Seek(u64),
    Stop,
    SetVolume(f32),
    SetMuted(bool),
}

/// What a test can see of the fakes and set on them.
#[derive(Default)]
pub struct Shared {
    pub calls: Vec<Call>,
    /// What the engine says its position is.
    pub position: Option<(EntryId, u64)>,
    /// The resolve requests the library was given.
    pub requests: Vec<(u64, TrackRef)>,
}

#[derive(Clone, Default)]
pub struct FakeEngine {
    pub shared: Rc<RefCell<Shared>>,
}

impl FakeEngine {
    fn call(&self, call: Call) {
        self.shared.borrow_mut().calls.push(call);
    }
}

impl EnginePort for FakeEngine {
    fn play(&mut self, track: EngineTrack) {
        self.call(Call::Play(track.entry));
    }

    fn set_next(&mut self, track: Option<EngineTrack>) {
        self.call(Call::SetNext(track.map(|track| track.entry)));
    }

    fn pause(&mut self) {
        self.call(Call::Pause);
    }

    fn resume(&mut self) {
        self.call(Call::Resume);
    }

    fn seek(&mut self, frames: u64) {
        self.call(Call::Seek(frames));
    }

    fn stop(&mut self) {
        self.call(Call::Stop);
    }

    fn set_volume(&mut self, volume: f32) {
        self.call(Call::SetVolume(volume));
    }

    fn set_muted(&mut self, muted: bool) {
        self.call(Call::SetMuted(muted));
    }

    fn sample_rate(&self) -> Option<u32> {
        Some(48_000)
    }

    fn position(&self) -> Option<(EntryId, u64)> {
        self.shared.borrow().position
    }
}

#[derive(Clone, Default)]
pub struct FakeLibrary {
    pub shared: Rc<RefCell<Shared>>,
}

impl LibraryPort for FakeLibrary {
    fn resolve(&mut self, ticket: u64, track: &TrackRef) {
        self.shared
            .borrow_mut()
            .requests
            .push((ticket, track.clone()));
    }
}

/// A core over the fakes, with a subscriber.
pub struct Rig {
    pub core: Core<FakeEngine, FakeLibrary>,
    pub shared: Rc<RefCell<Shared>>,
    pub changes: Receiver<Change>,
}

pub fn track(number: u32) -> TrackRef {
    TrackRef::file(format!("/music/{number}.flac"))
}

/// A core whose queue holds `tracks` tracks, as entries 1, 2, 3 and so on.
pub fn rig(tracks: u32) -> Rig {
    let shared = Rc::new(RefCell::new(Shared::default()));
    let mut core = Core::new(
        FakeEngine {
            shared: Rc::clone(&shared),
        },
        FakeLibrary {
            shared: Rc::clone(&shared),
        },
    );
    core.command(Command::Enqueue((1..=tracks).map(track).collect()));
    let (subscriber, changes) = mpsc::channel();
    core.subscribe(subscriber);
    // The test sees what happens from here on.
    let _everything = changes.recv();
    shared.borrow_mut().calls.clear();
    Rig {
        core,
        shared,
        changes,
    }
}

impl Rig {
    /// Answers the library request made last: the track is there.
    pub fn found(&mut self) {
        let (ticket, track) = self
            .shared
            .borrow()
            .requests
            .last()
            .cloned()
            .expect("a request");
        self.core.resolved(Resolved {
            ticket,
            result: Ok(track),
        });
    }

    /// Answers the library request made last: the track cannot be played.
    pub fn not_found(&mut self, reason: &str) {
        let (ticket, _) = self
            .shared
            .borrow()
            .requests
            .last()
            .cloned()
            .expect("a request");
        self.core.resolved(Resolved {
            ticket,
            result: Err(reason.to_owned()),
        });
    }

    /// Brings the core to playing entry 1: play, found, opened and started.
    /// The track is 100 seconds long and can be sought in.
    pub fn playing(&mut self) {
        self.core.command(Command::Play);
        self.found();
        self.core.report(EngineReport::TrackOpened {
            entry: EntryId(1),
            frames: Some(4_800_000),
            sample_rate: 48_000,
            seekable: true,
        });
        self.core.report(EngineReport::TrackStarted {
            entry: EntryId(1),
            position: 0,
        });
    }

    pub fn calls(&self) -> Vec<Call> {
        self.shared.borrow().calls.clone()
    }

    /// The calls made since `mark` calls had been made.
    pub fn calls_since(&self, mark: usize) -> Vec<Call> {
        self.shared.borrow().calls[mark..].to_vec()
    }

    pub fn call_count(&self) -> usize {
        self.shared.borrow().calls.len()
    }

    /// The changes published since the last time this was asked.
    pub fn published(&self) -> Vec<Change> {
        self.changes.try_iter().collect()
    }
}
