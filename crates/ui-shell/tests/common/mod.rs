//! A shell with stand-ins around it, for tests that drive the window.
#![allow(dead_code, reason = "each test file uses its own part of this")]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use i_slint_backend_testing::ElementHandle;
use softaux_library::TrackRef;
use softaux_library::reading::Priority;
use softaux_playback_core::core::Command;
use softaux_playback_core::state::{
    Change, EntryId, PlayState, Queue, QueueEntry, State, Transport,
};
use softaux_ui_shell::shell::{LibraryRequests, Shell};

/// What the shell asked of the Library.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Metadata(u64, TrackRef, Priority),
    CoverArt(u64, TrackRef, u32, Priority),
    Cancel(u64),
}

#[derive(Clone, Default)]
pub struct FakeLibrary(pub Rc<RefCell<Vec<Request>>>);

impl LibraryRequests for FakeLibrary {
    fn metadata(&self, ticket: u64, track: TrackRef, priority: Priority) {
        self.0
            .borrow_mut()
            .push(Request::Metadata(ticket, track, priority));
    }

    fn cover_art(&self, ticket: u64, track: TrackRef, size: u32, priority: Priority) {
        self.0
            .borrow_mut()
            .push(Request::CoverArt(ticket, track, size, priority));
    }

    fn cancel(&self, ticket: u64) {
        self.0.borrow_mut().push(Request::Cancel(ticket));
    }
}

pub struct Rig {
    pub shell: Shell,
    pub commands: Rc<RefCell<Vec<Command>>>,
    pub requests: Rc<RefCell<Vec<Request>>>,
}

pub fn track(number: u64) -> TrackRef {
    TrackRef::file(format!("/music/Album/{number:02} Track.flac"))
}

/// A queue of `entries` entries, ids from 1.
pub fn queue(entries: u64) -> Queue {
    Queue {
        entries: (1..=entries)
            .map(|number| QueueEntry {
                id: EntryId(number),
                track: track(number),
                unplayable: None,
            })
            .collect(),
        ..Queue::default()
    }
}

/// A state with a queue of three, the second entry playing ten seconds
/// into a three minute track.
pub fn playing() -> State {
    State {
        transport: Transport {
            state: PlayState::Playing,
            current: Some(EntryId(2)),
            position: Duration::from_secs(10),
            duration: Some(Duration::from_secs(180)),
            seekable: true,
        },
        queue: queue(3),
        ..State::default()
    }
}

/// A shell that has been given no state yet.
pub fn empty() -> Rig {
    i_slint_backend_testing::init_no_event_loop();
    let commands = Rc::new(RefCell::new(Vec::new()));
    let library = FakeLibrary::default();
    let requests = Rc::clone(&library.0);
    let shell = Shell::new(
        {
            let commands = Rc::clone(&commands);
            move |command| commands.borrow_mut().push(command)
        },
        library,
    )
    .unwrap();
    Rig {
        shell,
        commands,
        requests,
    }
}

/// A shell showing `state`.
pub fn showing(state: State) -> Rig {
    let rig = empty();
    rig.shell.apply(&Change::Everything(Box::new(state)));
    rig.commands.borrow_mut().clear();
    rig
}

impl Rig {
    /// The control with this accessible name.
    pub fn control(&self, label: &str) -> ElementHandle {
        self.controls(label)
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("there is no control named `{label}`"))
    }

    pub fn controls(&self, label: &str) -> Vec<ElementHandle> {
        ElementHandle::find_by_accessible_label(self.shell.window(), label).collect()
    }

    /// Does what activating the control with this name does.
    pub fn activate(&self, label: &str) {
        self.control(label).invoke_accessible_default_action();
    }

    pub fn commands(&self) -> Vec<Command> {
        self.commands.borrow().clone()
    }
}
