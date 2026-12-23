//! The window, kept in step with Playback Core.
//!
//! Everything here runs on the main thread. Changes from Playback Core and
//! answers from the Library are brought to it by whoever owns the shell and
//! handed to [`Shell::apply`] and [`Shell::library_event`]; what the
//! listener does goes out as commands. The shell shows the last state it
//! was given and keeps none of its own.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::{
    CloseRequestResponse, ComponentHandle, Image, LogicalSize, Model, ModelNotify, ModelRc,
    ModelTracker, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode, VecModel,
};
use softaux_library::TrackRef;
use softaux_library::cover::CoverImage;
use softaux_library::database::views::{Range, TracksOf};
use softaux_library::metadata::TrackMetadata;
use softaux_library::reading::Priority;
use softaux_library::service::{Library, LibraryEvent, PlaylistRequest, View};
use softaux_playback_core::core::Command;
use softaux_playback_core::state::{Change, EntryId, Notice, PlayState, QueueEntry, Repeat, State};

mod chain;
mod credits;
pub mod library;
mod lists;
mod plugins;
mod visualization;

pub use plugins::{DETAILS_INTERVAL, DiagnosticsSource, PluginDiagnostics, memory_text, time_text};

pub use visualization::{NoVisualization, Placement, SETTLE, VisualizationPort, placement};

use crate::ui;
use crate::view::{
    NoticeKind, NoticeTarget, NoticeView, displayed_position, format_time, notice_view,
    speed_between, track_lines,
};

/// How often the position shown is moved on while a track plays.
pub const POSITION_TICK: Duration = Duration::from_millis(100);

/// The least time between two reports of the position for how fast it
/// moves to be worked out from them.
const SPEED_REPORTS_APART: Duration = Duration::from_millis(100);

/// How many notices are kept on screen. An older one makes way for a new.
pub const NOTICES_SHOWN: usize = 5;

/// The side, in pixels, cover art is asked for at for the transport.
const COVER_SIZE: u32 = 256;

/// The keys the shell keeps its own settings under.
mod keys {
    pub const PANE: &str = "pane";
    pub const WIDTH: &str = "window.width";
    pub const HEIGHT: &str = "window.height";
    /// The colours: "dark", "light", or not kept to follow the system.
    pub const THEME: &str = "theme";
    /// Motion: "reduced", or not kept for all of it.
    pub const MOTION: &str = "motion";
}

/// What the shell asks of the Library. Nothing here waits: the answers come
/// back as events.
pub trait LibraryRequests {
    fn metadata(&self, ticket: u64, track: TrackRef, priority: Priority);
    fn cover_art(&self, ticket: u64, track: TrackRef, size: u32, priority: Priority);
    /// The answer to the request made with `ticket` is no longer wanted.
    fn cancel(&self, ticket: u64);
    fn list_folder(&self, ticket: u64, folder: PathBuf);
    fn playlist(&self, ticket: u64, request: PlaylistRequest);
    /// A range of the rows of a view of the library.
    fn view(&self, ticket: u64, view: View, range: Range);
    /// The tracks of an album or an artist, for playing.
    fn tracks_of(&self, ticket: u64, whose: TracksOf);
}

/// One of the platform's own dialogs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    /// Files to play, of the kinds with these extensions.
    OpenFiles { extensions: Vec<String> },
    /// A folder to browse.
    ChooseFolder,
    /// A folder to name as holding the listener's music.
    ChooseMusicFolder,
    /// A playlist file to open.
    OpenPlaylist,
    /// A plugin package to install.
    OpenPlugin,
    /// Where to save a playlist, with a name to start from.
    SavePlaylist { suggested: String },
}

/// What the listener chose in a dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogResult {
    Files(Vec<PathBuf>),
    Folder(PathBuf),
    /// A folder to name as holding the listener's music.
    MusicFolder(PathBuf),
    PlaylistToOpen(PathBuf),
    PlaylistToSave(PathBuf),
    /// A plugin package to install.
    Plugin(PathBuf),
}

/// Shows the platform's dialogs. A dialog does not hold the window up: it
/// is asked for here, and what the listener chose is handed to
/// [`Shell::dialog_result`] later. A dialog that is cancelled gives nothing.
pub trait Dialogs {
    fn ask(&self, dialog: Dialog);
}

/// For where there are no dialogs to show.
pub struct NoDialogs;

impl Dialogs for NoDialogs {
    fn ask(&self, _dialog: Dialog) {}
}

impl LibraryRequests for Library {
    fn metadata(&self, ticket: u64, track: TrackRef, priority: Priority) {
        self.request_metadata(ticket, track, priority);
    }

    fn cover_art(&self, ticket: u64, track: TrackRef, size: u32, priority: Priority) {
        self.request_cover_art(ticket, track, size, priority);
    }

    fn cancel(&self, ticket: u64) {
        self.cancel_read(ticket);
    }

    fn list_folder(&self, ticket: u64, folder: PathBuf) {
        Library::list_folder(self, ticket, folder);
    }

    fn playlist(&self, ticket: u64, request: PlaylistRequest) {
        Library::playlist(self, ticket, request);
    }

    fn view(&self, ticket: u64, view: View, range: Range) {
        Library::view(self, ticket, view, range);
    }

    fn tracks_of(&self, ticket: u64, whose: TracksOf) {
        Library::tracks_of(self, ticket, whose);
    }
}

impl<T: LibraryRequests> LibraryRequests for Arc<T> {
    fn metadata(&self, ticket: u64, track: TrackRef, priority: Priority) {
        (**self).metadata(ticket, track, priority);
    }

    fn cover_art(&self, ticket: u64, track: TrackRef, size: u32, priority: Priority) {
        (**self).cover_art(ticket, track, size, priority);
    }

    fn cancel(&self, ticket: u64) {
        (**self).cancel(ticket);
    }

    fn list_folder(&self, ticket: u64, folder: PathBuf) {
        (**self).list_folder(ticket, folder);
    }

    fn playlist(&self, ticket: u64, request: PlaylistRequest) {
        (**self).playlist(ticket, request);
    }

    fn view(&self, ticket: u64, view: View, range: Range) {
        (**self).view(ticket, view, range);
    }

    fn tracks_of(&self, ticket: u64, whose: TracksOf) {
        (**self).tracks_of(ticket, whose);
    }
}

/// The queue as the list shows it. Rows are made when the list asks for
/// them, so a queue of any length costs what is on screen.
pub struct QueueModel {
    entries: RefCell<Vec<QueueEntry>>,
    current: Cell<Option<EntryId>>,
    metadata: RefCell<HashMap<TrackRef, Arc<TrackMetadata>>>,
    notify: ModelNotify,
}

impl QueueModel {
    fn new() -> Self {
        Self {
            entries: RefCell::new(Vec::new()),
            current: Cell::new(None),
            metadata: RefCell::new(HashMap::new()),
            notify: ModelNotify::default(),
        }
    }

    fn set_entries(&self, entries: &[QueueEntry]) {
        if *self.entries.borrow() == entries {
            return;
        }
        *self.entries.borrow_mut() = entries.to_vec();
        self.notify.reset();
    }

    fn set_current(&self, current: Option<EntryId>) {
        let before = self.current.replace(current);
        if before == current {
            return;
        }
        // The two rows whose look changes.
        let entries = self.entries.borrow();
        for changed in [before, current].into_iter().flatten() {
            if let Some(row) = entries.iter().position(|entry| entry.id == changed) {
                self.notify.row_changed(row);
            }
        }
    }

    fn set_metadata(&self, track: &TrackRef, metadata: Arc<TrackMetadata>) {
        self.metadata.borrow_mut().insert(track.clone(), metadata);
        for (row, entry) in self.entries.borrow().iter().enumerate() {
            if entry.track == *track {
                self.notify.row_changed(row);
            }
        }
    }

    fn metadata_of(&self, track: &TrackRef) -> Option<Arc<TrackMetadata>> {
        self.metadata.borrow().get(track).cloned()
    }

    fn entry(&self, row: usize) -> Option<QueueEntry> {
        self.entries.borrow().get(row).cloned()
    }
}

impl Model for QueueModel {
    type Data = ui::QueueRow;

    fn row_count(&self) -> usize {
        self.entries.borrow().len()
    }

    fn row_data(&self, row: usize) -> Option<ui::QueueRow> {
        let entries = self.entries.borrow();
        let entry = entries.get(row)?;
        let metadata = self.metadata.borrow().get(&entry.track).cloned();
        let (title, subtitle) = track_lines(&entry.track, metadata.as_deref());
        Some(ui::QueueRow {
            title: title.into(),
            subtitle: subtitle.into(),
            duration: metadata
                .and_then(|metadata| metadata.duration)
                .map(format_time)
                .unwrap_or_default()
                .into(),
            current: self.current.get() == Some(entry.id),
            problem: entry.unplayable.clone().unwrap_or_default().into(),
        })
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }

    fn as_any(&self) -> &dyn core::any::Any {
        self
    }
}

struct Inner {
    window: slint::Weak<ui::AppWindow>,
    commands: Box<dyn Fn(Command)>,
    library: Box<dyn LibraryRequests>,
    /// The last state Playback Core published.
    state: RefCell<State>,
    queue: Rc<QueueModel>,
    notices: RefCell<Vec<NoticeView>>,
    notice_rows: Rc<VecModel<ui::NoticeRow>>,
    /// The position as last reported, and when.
    reported: Cell<(Duration, Instant)>,
    /// How fast the position has been moving between reports, and the
    /// entry those were of. An effect that plays audio faster or slower
    /// makes it another than 1.
    speed: Cell<f32>,
    reported_of: Cell<Option<EntryId>>,
    /// The track the transport shows, to tell when it becomes another.
    shown_track: RefCell<Option<TrackRef>>,
    /// The ticket of the request for the picture the transport waits for.
    cover_ticket: Cell<u64>,
    next_ticket: Cell<u64>,
    /// Whether the window has been given the size and pane it was closed
    /// with.
    restored: Cell<bool>,
    dialogs: Box<dyn Dialogs>,
    /// The tags asked for because their rows are in view, by track, with
    /// the ticket each was asked with.
    visible_requests: RefCell<HashMap<TrackRef, u64>>,
    detail_rows: Rc<VecModel<ui::DetailRow>>,
    files: RefCell<lists::Files>,
    file_rows: Rc<VecModel<ui::FileRow>>,
    playlists: RefCell<lists::Playlists>,
    playlist_names: Rc<VecModel<slint::SharedString>>,
    playlist_rows: Rc<VecModel<ui::PlaylistRow>>,
    library_view: RefCell<library::Library>,
    library_rows: Rc<library::LibraryModel>,
    folder_rows: Rc<VecModel<ui::MusicFolderRow>>,
    /// Where the player's own playlists are kept.
    playlists_folder: PathBuf,
    /// The folder the files view starts in.
    music_folder: PathBuf,
    slot_rows: Rc<VecModel<ui::SlotRow>>,
    /// The plugin the parameter panel is for.
    panel_target: RefCell<Option<softaux_playback_core::core::Target>>,
    control_rows: Rc<VecModel<ui::ControlRow>>,
    preset_rows: Rc<VecModel<ui::PresetRow>>,
    diagnostics: DiagnosticsSource,
    /// The ids of the plugins in the order the plugins view lists them.
    listed_plugins: RefCell<Vec<String>>,
    /// The credits window, once it has been opened.
    credits: RefCell<Option<ui::CreditsWindow>>,
    plugin_rows: Rc<VecModel<ui::PluginRow>>,
    rejected_rows: Rc<VecModel<ui::RejectedRow>>,
    log_rows: Rc<VecModel<ui::LogRow>>,
    /// The plugin whose details are open.
    details_of: RefCell<Option<String>>,
    /// Runs while a plugin's details are open.
    details_clock: Timer,
    device_names: Rc<VecModel<slint::SharedString>>,
    visualizations: Box<dyn VisualizationPort>,
    visualization: RefCell<visualization::Visualization>,
    visualizer_names: Rc<VecModel<slint::SharedString>>,
    /// Runs out when the visualization area has kept its size for a moment.
    settle: Timer,
}

impl Inner {
    fn window(&self) -> Option<ui::AppWindow> {
        self.window.upgrade()
    }

    fn send(&self, command: Command) {
        (self.commands)(command);
    }

    fn ticket(&self) -> u64 {
        let ticket = self.next_ticket.get();
        self.next_ticket.set(ticket + 1);
        ticket
    }

    /// The track of the current entry.
    fn current_track(&self) -> Option<TrackRef> {
        let state = self.state.borrow();
        let current = state.transport.current?;
        Some(state.queue.entry(current)?.track.clone())
    }

    fn show_position(&self, window: &ui::AppWindow, now: Instant) {
        let state = self.state.borrow();
        let (reported, at) = self.reported.get();
        let position = displayed_position(
            reported,
            now.saturating_duration_since(at),
            state.transport.state == PlayState::Playing,
            self.speed.get(),
            state.transport.duration,
        );
        let transport = window.global::<ui::Transport>();
        transport.set_position_ms(i32::try_from(position.as_millis()).unwrap_or(i32::MAX));
        transport.set_position_text(format_time(position).into());
    }

    /// Shows what is playing and how.
    fn show_transport(&self) {
        let Some(window) = self.window() else { return };
        let transport = window.global::<ui::Transport>();
        let track = self.current_track();
        {
            let state = self.state.borrow();
            let playing = &state.transport;
            transport.set_state(match playing.state {
                PlayState::Stopped => ui::PlayState::Stopped,
                PlayState::Loading => ui::PlayState::Loading,
                PlayState::Playing => ui::PlayState::Playing,
                PlayState::Paused => ui::PlayState::Paused,
            });
            transport.set_has_duration(playing.duration.is_some());
            let length = playing.duration.unwrap_or_default();
            transport.set_duration_ms(i32::try_from(length.as_millis()).unwrap_or(i32::MAX));
            transport
                .set_duration_text(playing.duration.map(format_time).unwrap_or_default().into());
            transport.set_seekable(playing.seekable);
            transport.set_has_entries(!state.queue.entries.is_empty());
            transport.set_shuffle(state.queue.shuffle);
            transport.set_repeat(match state.queue.repeat {
                Repeat::Off => ui::RepeatMode::Off,
                Repeat::All => ui::RepeatMode::All,
                Repeat::One => ui::RepeatMode::One,
            });
            let now = Instant::now();
            let (before, at) = self.reported.get();
            let same_track =
                self.reported_of.get() == playing.current && playing.state == PlayState::Playing;
            if !same_track {
                self.speed.set(1.0);
            } else if playing.position != before
                && now.saturating_duration_since(at) >= SPEED_REPORTS_APART
            {
                // Half of the way to what the latest two reports say, so
                // that one report that came late does not show.
                let measured =
                    speed_between(before, playing.position, now.saturating_duration_since(at));
                self.speed
                    .set(self.speed.get() + (measured - self.speed.get()) / 2.0);
            }
            self.reported_of.set(playing.current);
            self.reported.set((playing.position, now));
        }
        self.show_position(&window, Instant::now());

        match &track {
            Some(track) => {
                let metadata = self.queue.metadata_of(track);
                let (title, subtitle) = track_lines(track, metadata.as_deref());
                transport.set_title(title.into());
                transport.set_subtitle(subtitle.into());
            }
            None => {
                transport.set_title("".into());
                transport.set_subtitle("".into());
            }
        }
        // Another track: its tags and picture are asked for, ahead of
        // everything else that is being read.
        if *self.shown_track.borrow() != track {
            transport.set_has_cover(false);
            self.library.cancel(self.cover_ticket.get());
            if let Some(track) = &track {
                if self.queue.metadata_of(track).is_none() {
                    self.library
                        .metadata(self.ticket(), track.clone(), Priority::Playing);
                }
                let ticket = self.ticket();
                self.cover_ticket.set(ticket);
                self.library
                    .cover_art(ticket, track.clone(), COVER_SIZE, Priority::Playing);
            }
            *self.shown_track.borrow_mut() = track;
        }
        self.queue
            .set_current(self.state.borrow().transport.current);
    }

    fn show_output(&self) {
        let Some(window) = self.window() else { return };
        let transport = window.global::<ui::Transport>();
        let state = self.state.borrow();
        transport.set_volume(state.output.volume);
        transport.set_muted(state.output.muted);
    }

    fn show_queue(&self) {
        self.queue.set_entries(&self.state.borrow().queue.entries);
    }

    fn show_notice(&self, notice: &Notice) {
        let view = notice_view(notice, &self.state.borrow());
        self.notice_rows.push(ui::NoticeRow {
            kind: match view.kind {
                NoticeKind::Unplayable => ui::NoticeKind::Unplayable,
                NoticeKind::StoppedAfterFailures => ui::NoticeKind::StoppedAfterFailures,
                NoticeKind::DropoutSlot => ui::NoticeKind::DropoutSlot,
                NoticeKind::DropoutDecoder => ui::NoticeKind::DropoutDecoder,
                NoticeKind::DropoutSystem => ui::NoticeKind::DropoutSystem,
                NoticeKind::PluginSwitchedOff => ui::NoticeKind::PluginSwitchedOff,
                NoticeKind::VisualizerStopped => ui::NoticeKind::VisualizerStopped,
                NoticeKind::NoFormats => ui::NoticeKind::NoFormats,
                NoticeKind::NoAudioOutput => ui::NoticeKind::NoAudioOutput,
                NoticeKind::InstallFailed => ui::NoticeKind::InstallFailed,
                NoticeKind::RemoveFailed => ui::NoticeKind::RemoveFailed,
                NoticeKind::StateUnreadable => ui::NoticeKind::StateUnreadable,
                NoticeKind::LibraryRemade => ui::NoticeKind::LibraryRemade,
                NoticeKind::FolderUnwatched => ui::NoticeKind::FolderUnwatched,
            },
            subject: view.subject.as_str().into(),
            detail: view.detail.as_str().into(),
            link: match view.target {
                NoticeTarget::Nothing => ui::NoticeLink::Nothing,
                NoticeTarget::Entry(_) => ui::NoticeLink::Track,
                NoticeTarget::Slot(_) | NoticeTarget::Plugins | NoticeTarget::Visualization => {
                    ui::NoticeLink::Plugin
                }
            },
        });
        let mut notices = self.notices.borrow_mut();
        notices.push(view);
        // The oldest makes way.
        while notices.len() > NOTICES_SHOWN {
            notices.remove(0);
            self.notice_rows.remove(0);
        }
    }

    fn open_pane(&self, pane: &str) {
        if let Some(window) = self.window() {
            window.global::<ui::Shell>().set_pane(pane.into());
        }
        self.send(Command::SetUiSetting {
            key: keys::PANE.into(),
            value: pane.into(),
        });
        self.pane_changed(pane);
    }

    /// Gives the window the size and the pane it was closed with. Done
    /// once, with the first state.
    fn restore(&self) {
        if self.restored.replace(true) {
            return;
        }
        let Some(window) = self.window() else { return };
        // The views that show what is on disk are filled.
        self.list_folder(&self.music_folder.clone());
        self.list_playlists();
        let state = self.state.borrow();
        let setting = |key: &str| state.settings.ui(key);
        if let Some(pane) = setting(keys::PANE) {
            window.global::<ui::Shell>().set_pane(pane.into());
        }
        let number = |key: &str| setting(key).and_then(|value| value.parse::<f32>().ok());
        if let (Some(width), Some(height)) = (number(keys::WIDTH), number(keys::HEIGHT))
            && width >= 200.0
            && height >= 200.0
        {
            window.window().set_size(LogicalSize::new(width, height));
        }
    }

    /// Has Playback Core keep the window's size.
    fn save_geometry(&self) {
        let Some(window) = self.window() else { return };
        let size = window
            .window()
            .size()
            .to_logical(window.window().scale_factor());
        for (key, value) in [(keys::WIDTH, size.width), (keys::HEIGHT, size.height)] {
            self.send(Command::SetUiSetting {
                key: key.into(),
                value: format!("{}", value.round()),
            });
        }
    }
}

/// The player's window.
pub struct Shell {
    window: ui::AppWindow,
    inner: Rc<Inner>,
    /// Moves the position on while a track plays.
    clock: Timer,
}

/// What a shell is made with.
pub struct ShellParts {
    /// Where what the listener does goes.
    pub commands: Box<dyn Fn(Command)>,
    pub library: Box<dyn LibraryRequests>,
    pub dialogs: Box<dyn Dialogs>,
    /// The folder the files view starts in.
    pub music_folder: PathBuf,
    /// Where the player's own playlists are kept.
    pub playlists_folder: PathBuf,
    pub visualizations: Box<dyn VisualizationPort>,
    /// How a plugin is doing, for its details.
    pub diagnostics: DiagnosticsSource,
}

impl Shell {
    /// Creates the window. It shows nothing until it is given a state.
    pub fn new(parts: ShellParts) -> Result<Self, slint::PlatformError> {
        let window = ui::AppWindow::new()?;
        keep_submissions_clear_of(window.window());
        let queue = Rc::new(QueueModel::new());
        let notice_rows = Rc::new(VecModel::default());
        let detail_rows = Rc::new(VecModel::default());
        let file_rows = Rc::new(VecModel::default());
        let playlist_names = Rc::new(VecModel::default());
        let playlist_rows = Rc::new(VecModel::default());
        let library_rows = Rc::new(library::LibraryModel::new());
        let folder_rows = Rc::new(VecModel::default());
        let slot_rows = Rc::new(VecModel::default());
        let control_rows = Rc::new(VecModel::default());
        let preset_rows = Rc::new(VecModel::default());
        let inner = Rc::new(Inner {
            window: window.as_weak(),
            commands: parts.commands,
            library: parts.library,
            state: RefCell::new(State::default()),
            queue: Rc::clone(&queue),
            notices: RefCell::new(Vec::new()),
            notice_rows: Rc::clone(&notice_rows),
            reported: Cell::new((Duration::ZERO, Instant::now())),
            speed: Cell::new(1.0),
            reported_of: Cell::new(None),
            shown_track: RefCell::new(None),
            cover_ticket: Cell::new(0),
            // Above the tickets Playback Core uses with the same Library.
            next_ticket: Cell::new(1 << 40),
            restored: Cell::new(false),
            dialogs: parts.dialogs,
            visible_requests: RefCell::new(HashMap::new()),
            detail_rows: Rc::clone(&detail_rows),
            files: RefCell::new(lists::Files::default()),
            file_rows: Rc::clone(&file_rows),
            playlists: RefCell::new(lists::Playlists::default()),
            playlist_names: Rc::clone(&playlist_names),
            playlist_rows: Rc::clone(&playlist_rows),
            library_view: RefCell::new(library::Library::default()),
            library_rows: Rc::clone(&library_rows),
            folder_rows: Rc::clone(&folder_rows),
            playlists_folder: parts.playlists_folder,
            music_folder: parts.music_folder,
            slot_rows: Rc::clone(&slot_rows),
            panel_target: RefCell::new(None),
            control_rows: Rc::clone(&control_rows),
            preset_rows: Rc::clone(&preset_rows),
            diagnostics: parts.diagnostics,
            listed_plugins: RefCell::default(),
            credits: RefCell::default(),
            plugin_rows: Rc::new(VecModel::default()),
            rejected_rows: Rc::new(VecModel::default()),
            log_rows: Rc::new(VecModel::default()),
            details_of: RefCell::default(),
            details_clock: Timer::default(),
            device_names: Rc::new(VecModel::default()),
            visualizations: parts.visualizations,
            visualization: RefCell::new(visualization::Visualization::default()),
            visualizer_names: Rc::new(VecModel::default()),
            settle: Timer::default(),
        });
        inner.connect_visualization(&window);
        inner.connect_plugins(&window);
        let chain_view = window.global::<ui::ChainView>();
        chain_view.set_slots(ModelRc::from(slot_rows));
        let panel = window.global::<ui::Panel>();
        panel.set_controls(ModelRc::from(control_rows));
        panel.set_presets(ModelRc::from(preset_rows));
        inner.connect_chain(&window);
        window
            .global::<ui::QueueView>()
            .set_details(ModelRc::from(detail_rows));
        window
            .global::<ui::FilesView>()
            .set_rows(ModelRc::from(file_rows));
        let playlists_view = window.global::<ui::PlaylistsView>();
        playlists_view.set_names(ModelRc::from(playlist_names));
        playlists_view.set_entries(ModelRc::from(playlist_rows));
        inner.connect_queue(&window);
        inner.connect_files(&window);
        inner.connect_playlists(&window);
        window
            .global::<ui::LibraryView>()
            .set_rows(ModelRc::from(library_rows));
        inner.connect_library(&window);
        window
            .global::<ui::SettingsView>()
            .set_music_folders(ModelRc::from(folder_rows));

        window
            .global::<ui::QueueView>()
            .set_rows(ModelRc::from(queue as Rc<dyn Model<Data = ui::QueueRow>>));
        window
            .global::<ui::Notices>()
            .set_rows(ModelRc::from(notice_rows));

        let transport = window.global::<ui::Transport>();
        let send = |command: fn() -> Command| {
            let inner = Rc::clone(&inner);
            move || inner.send(command())
        };
        transport.on_toggle_play(send(|| Command::TogglePlay));
        transport.on_stop(send(|| Command::Stop));
        transport.on_next(send(|| Command::Next));
        transport.on_previous(send(|| Command::Previous));
        transport.on_seek({
            let inner = Rc::clone(&inner);
            move |milliseconds| {
                inner.send(Command::Seek(Duration::from_millis(
                    u64::try_from(milliseconds).unwrap_or(0),
                )));
            }
        });
        transport.on_set_volume({
            let inner = Rc::clone(&inner);
            move |volume| inner.send(Command::SetVolume(volume))
        });
        transport.on_toggle_mute({
            let inner = Rc::clone(&inner);
            move || {
                let muted = inner.state.borrow().output.muted;
                inner.send(Command::SetMuted(!muted));
            }
        });
        transport.on_set_shuffle({
            let inner = Rc::clone(&inner);
            move |shuffle| inner.send(Command::SetShuffle(shuffle))
        });
        transport.on_cycle_repeat({
            let inner = Rc::clone(&inner);
            move || {
                let next = match inner.state.borrow().queue.repeat {
                    Repeat::Off => Repeat::All,
                    Repeat::All => Repeat::One,
                    Repeat::One => Repeat::Off,
                };
                inner.send(Command::SetRepeat(next));
            }
        });

        window.global::<ui::QueueView>().on_play({
            let inner = Rc::clone(&inner);
            move |row| {
                if let Some(entry) = usize::try_from(row)
                    .ok()
                    .and_then(|row| inner.queue.entry(row))
                {
                    inner.send(Command::PlayEntry(entry.id));
                }
            }
        });

        let notices = window.global::<ui::Notices>();
        notices.on_dismiss({
            let inner = Rc::clone(&inner);
            move |row| {
                let Ok(row) = usize::try_from(row) else {
                    return;
                };
                if row < inner.notices.borrow().len() {
                    inner.notices.borrow_mut().remove(row);
                    inner.notice_rows.remove(row);
                }
            }
        });
        notices.on_follow({
            let inner = Rc::clone(&inner);
            move |row| {
                let target = usize::try_from(row).ok().and_then(|row| {
                    inner
                        .notices
                        .borrow()
                        .get(row)
                        .map(|view| view.target.clone())
                });
                match target {
                    Some(NoticeTarget::Entry(_)) => inner.open_pane("queue"),
                    Some(NoticeTarget::Slot(_)) => inner.open_pane("chain"),
                    Some(NoticeTarget::Plugins) => inner.open_pane("plugins"),
                    Some(NoticeTarget::Visualization) => inner.open_pane("visualization"),
                    Some(NoticeTarget::Nothing) | None => {}
                }
            }
        });

        window.global::<ui::Shell>().on_pane_opened({
            let inner = Rc::clone(&inner);
            move |pane| {
                inner.send(Command::SetUiSetting {
                    key: keys::PANE.into(),
                    value: pane.as_str().into(),
                });
                inner.pane_changed(&pane);
            }
        });

        window.global::<ui::Shell>().on_show_credits({
            let inner = Rc::clone(&inner);
            move || inner.show_credits()
        });

        window.global::<ui::Shell>().on_quit({
            let inner = Rc::clone(&inner);
            move || {
                inner.save_geometry();
                // With its windows hidden, the player's run comes to an end.
                inner.set_detached(false);
                if let Some(credits) = inner.credits.borrow().as_ref() {
                    let _ = credits.hide();
                }
                if let Some(window) = inner.window() {
                    let _ = window.hide();
                }
            }
        });

        window.window().on_close_requested({
            let inner = Rc::clone(&inner);
            move || {
                inner.save_geometry();
                // The credits do not keep the player running.
                if let Some(credits) = inner.credits.borrow().as_ref() {
                    let _ = credits.hide();
                }
                CloseRequestResponse::HideWindow
            }
        });

        let clock = Timer::default();
        clock.start(TimerMode::Repeated, POSITION_TICK, {
            let inner = Rc::clone(&inner);
            move || {
                if let Some(window) = inner.window() {
                    inner.show_position(&window, Instant::now());
                }
                // A window that was minimized or brought back is noticed
                // here.
                inner.update_visualization_visibility();
            }
        });

        Ok(Self {
            window,
            inner,
            clock,
        })
    }

    pub fn window(&self) -> &ui::AppWindow {
        &self.window
    }

    /// Shows the page of every control the player draws, in place of the
    /// panes.
    pub fn show_controls_page(&self) {
        self.window.global::<ui::Shell>().set_controls_page(true);
    }

    /// Takes in a change Playback Core published and shows it.
    pub fn apply(&self, change: &Change) {
        let inner = &self.inner;
        inner.state.borrow_mut().apply(change);
        match change {
            Change::Everything(_) => {
                inner.restore();
                inner.show_queue();
                inner.show_transport();
                inner.show_output();
                inner.show_chain();
                inner.show_visualizers();
                inner.show_plugins();
                inner.show_settings();
                inner.show_library_state();
                let pane = inner
                    .window()
                    .map(|window| window.global::<ui::Shell>().get_pane());
                if let Some(pane) = pane {
                    inner.pane_changed(&pane);
                }
                inner.show_panel();
            }
            Change::Transport(_) => inner.show_transport(),
            Change::Queue(_) => {
                inner.show_queue();
                inner.show_transport();
                inner.show_details();
            }
            Change::Output(_) => inner.show_output(),
            Change::Notice(notice) => inner.show_notice(notice),
            Change::Chain(_) | Change::Plugins(_) => {
                inner.show_chain();
                inner.show_visualizers();
                inner.show_plugins();
                inner.show_panel();
            }
            Change::ChainLoad(_) => inner.show_chain(),
            Change::Visualizer(_) => {
                inner.show_visualizers();
                inner.show_plugins();
                inner.show_panel();
            }
            Change::Decoders(_) => {
                inner.show_plugins();
                inner.show_panel();
            }
            Change::Presets(_) => inner.show_panel(),
            Change::Settings(_) | Change::Audio(_) | Change::Devices(_) => inner.show_settings(),
            Change::Measuring(_) => inner.show_measuring(),
            Change::MusicFolders(_) | Change::Scan(_) => {
                inner.show_settings();
                inner.show_library_state();
            }
        }
    }

    /// Takes in an answer from the Library.
    pub fn library_event(&self, event: LibraryEvent) {
        let inner = &self.inner;
        match event {
            LibraryEvent::Metadata { track, result, .. } => {
                inner.visible_requests.borrow_mut().remove(&track);
                if let Ok(metadata) = result {
                    inner.queue.set_metadata(&track, metadata);
                    if inner.current_track().as_ref() == Some(&track) {
                        inner.show_transport();
                    }
                    inner.show_details();
                }
            }
            LibraryEvent::FolderListed { ticket, result, .. } => {
                inner.folder_listed(ticket, result);
            }
            LibraryEvent::Playlists { result, .. } => inner.playlists_listed(result),
            LibraryEvent::PlaylistLoaded { ticket, result } => {
                inner.playlist_loaded(ticket, result);
            }
            LibraryEvent::PlaylistChanged { result, .. } => inner.playlist_changed(result),
            LibraryEvent::View { ticket, result } => inner.library_rows_answered(ticket, result),
            LibraryEvent::TracksOf { ticket, result } => {
                inner.library_tracks_answered(ticket, result);
            }
            LibraryEvent::LibraryChanged { unreadable } => inner.library_changed(unreadable),
            LibraryEvent::CoverArt {
                ticket,
                result: Ok(Some(image)),
                ..
            } if ticket == inner.cover_ticket.get() => {
                if let Some(window) = inner.window() {
                    let transport = window.global::<ui::Transport>();
                    transport.set_cover(cover_image(&image));
                    transport.set_has_cover(true);
                }
            }
            _ => {}
        }
    }

    /// Takes a finished frame from the Visualization Host and shows it.
    pub fn frame(&self, frame: softaux_visualization_host::target::Frame) {
        self.inner.show_frame(frame);
    }

    /// The window the visualization is in, when it has one of its own.
    pub fn has_visualization_window(&self) -> bool {
        self.inner.visualization.borrow().window.is_some()
    }

    /// Opens the credits window, as Help → Show credits does.
    pub fn show_credits(&self) {
        self.inner.show_credits();
    }

    /// The credits window, while it is open.
    pub fn credits_window(&self) -> Option<ui::CreditsWindow> {
        self.inner
            .credits
            .borrow()
            .as_ref()
            .filter(|window| window.window().is_visible())
            .map(ComponentHandle::clone_strong)
    }

    /// Takes in what the listener chose in one of the platform's dialogs.
    pub fn dialog_result(&self, result: DialogResult) {
        self.inner.dialog_result(result);
    }

    /// Moves the position shown on to where playback is at `now`. The
    /// shell's own clock does this ten times a second.
    pub fn tick(&self, now: Instant) {
        self.inner.show_position(&self.window, now);
    }

    /// Shows the window and runs until it is closed.
    pub fn run(&self) -> Result<(), slint::PlatformError> {
        let _clock = &self.clock;
        self.window.run()
    }
}

/// A picture from the Library as an image the window can show.
fn cover_image(image: &CoverImage) -> Image {
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        &image.rgba,
        image.width,
        image.height,
    ))
}

/// Keeps the visualizers' GPU work from being submitted while this window
/// handles an event in which its surface may be configured again: a change
/// of size or scale, and a redraw, which reconfigures a surface that has
/// gone out of date. The window and the visualizers draw on one device, and
/// configuring a surface fails if work reaches the device from another
/// thread meanwhile; see `softaux_visualization_host::gate`.
///
/// The gate is held from before Slint handles the event until the event
/// loop comes round again. A window that is not a winit window, as in the
/// tests, has no such events and nothing is done.
pub(crate) fn keep_submissions_clear_of(window: &slint::Window) {
    use slint::winit_030::winit::event::WindowEvent;
    use slint::winit_030::{EventResult, WinitWindowAccessor};
    use softaux_visualization_host::gate::submit_gate;

    window.on_winit_window_event(|_, event| {
        if matches!(
            event,
            WindowEvent::Resized(_)
                | WindowEvent::ScaleFactorChanged { .. }
                | WindowEvent::RedrawRequested
        ) {
            submit_gate().hold();
            // Released when the event has been handled; at once if the
            // event loop takes nothing more.
            if slint::invoke_from_event_loop(|| submit_gate().release()).is_err() {
                submit_gate().release();
            }
        }
        EventResult::Propagate
    });
}
