//! A shell with stand-ins around it, for tests that drive the window.
#![allow(dead_code, reason = "each test file uses its own part of this")]

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use i_slint_backend_testing::ElementHandle;
use slint::ComponentHandle;
use softaux_library::TrackRef;
use softaux_library::database::views::{Range, TracksOf};
use softaux_library::reading::Priority;
use softaux_library::service::{PlaylistRequest, View};
use softaux_playback_core::core::Command;
use softaux_playback_core::state::{
    Change, EntryId, PlayState, Queue, QueueEntry, State, Transport,
};
use softaux_ui_shell::shell::{
    Dialog, Dialogs, LibraryRequests, PluginDiagnostics, Shell, ShellParts, VisualizationPort,
};
use softaux_visualization_host::target::SurfaceSize;

/// What the shell asked of the Library.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Metadata(u64, TrackRef, Priority),
    CoverArt(u64, TrackRef, u32, Priority),
    Cancel(u64),
    ListFolder(u64, PathBuf),
    Playlist(u64, PlaylistRequest),
    View(u64, View, Range),
    TracksOf(u64, TracksOf),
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

    fn list_folder(&self, ticket: u64, folder: PathBuf) {
        self.0
            .borrow_mut()
            .push(Request::ListFolder(ticket, folder));
    }

    fn playlist(&self, ticket: u64, request: PlaylistRequest) {
        self.0.borrow_mut().push(Request::Playlist(ticket, request));
    }

    fn view(&self, ticket: u64, view: View, range: Range) {
        self.0.borrow_mut().push(Request::View(ticket, view, range));
    }

    fn tracks_of(&self, ticket: u64, whose: TracksOf) {
        self.0.borrow_mut().push(Request::TracksOf(ticket, whose));
    }
}

/// Notes the dialogs asked for.
#[derive(Clone, Default)]
pub struct FakeDialogs(pub Rc<RefCell<Vec<Dialog>>>);

impl Dialogs for FakeDialogs {
    fn ask(&self, dialog: Dialog) {
        self.0.borrow_mut().push(dialog);
    }
}

pub struct Rig {
    pub shell: Shell,
    pub commands: Rc<RefCell<Vec<Command>>>,
    pub requests: Rc<RefCell<Vec<Request>>>,
    pub dialogs: Rc<RefCell<Vec<Dialog>>>,
    pub visualization: Rc<RefCell<Vec<Told>>>,
    /// The figures the shell is given for a plugin, by plugin id.
    pub diagnostics: Rc<RefCell<HashMap<String, PluginDiagnostics>>>,
}

/// What the Visualization Host was told.
#[derive(Debug, Clone, PartialEq)]
pub enum Told {
    Surface(Option<SurfaceSize>),
    Visible(bool),
    /// A texture was handed back, of this size.
    GivenBack(u32, u32),
}

#[derive(Clone, Default)]
pub struct FakeVisualization(pub Rc<RefCell<Vec<Told>>>);

impl VisualizationPort for FakeVisualization {
    fn surface(&self, surface: Option<SurfaceSize>) {
        self.0.borrow_mut().push(Told::Surface(surface));
    }

    fn visible(&self, visible: bool) {
        self.0.borrow_mut().push(Told::Visible(visible));
    }

    fn give_back(&self, texture: wgpu::Texture) {
        self.0
            .borrow_mut()
            .push(Told::GivenBack(texture.width(), texture.height()));
    }
}

pub const MUSIC: &str = "/home/listener/Music";
pub const PLAYLISTS: &str = "/home/listener/.local/share/softaux/playlists";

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
    let dialogs = FakeDialogs::default();
    let asked = Rc::clone(&dialogs.0);
    let diagnostics: Rc<RefCell<HashMap<String, PluginDiagnostics>>> = Rc::default();
    let figures = Rc::clone(&diagnostics);
    let visualizations = FakeVisualization::default();
    let told = Rc::clone(&visualizations.0);
    let shell = Shell::new(ShellParts {
        commands: Box::new({
            let commands = Rc::clone(&commands);
            move |command| commands.borrow_mut().push(command)
        }),
        library: Box::new(library),
        dialogs: Box::new(dialogs),
        music_folder: MUSIC.into(),
        playlists_folder: PLAYLISTS.into(),
        visualizations: Box::new(visualizations),
        diagnostics: Box::new(move |plugin| figures.borrow().get(plugin).cloned()),
    })
    .unwrap();
    Rig {
        shell,
        commands,
        requests,
        dialogs: asked,
        visualization: told,
        diagnostics,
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

    /// The controls with this accessible name in the views. The menu bar
    /// has entries with the names of some of them; those are left out.
    pub fn controls(&self, label: &str) -> Vec<ElementHandle> {
        ElementHandle::find_by_accessible_label(self.shell.window(), label)
            .filter(|element| element.id().is_none_or(|id| !id.starts_with("MenuBar")))
            .collect()
    }

    /// The ticket of the request made last that `pick` picks out.
    pub fn last_ticket(&self, pick: impl Fn(&Request) -> Option<u64>) -> u64 {
        self.requests
            .borrow()
            .iter()
            .rev()
            .find_map(pick)
            .expect("such a request was made")
    }

    /// Does what activating the control with this name does.
    /// Makes the window tall enough to hold a whole pane that scrolls:
    /// what is scrolled out of view is not there to be found.
    pub fn make_tall(&self) {
        self.shell
            .window()
            .window()
            .set_size(slint::PhysicalSize::new(1400, 2400));
    }

    pub fn activate(&self, label: &str) {
        self.control(label).invoke_accessible_default_action();
    }

    pub fn commands(&self) -> Vec<Command> {
        self.commands.borrow().clone()
    }
}
