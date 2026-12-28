//! Stand-ins for the Audio Engine and the Library, for tests.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use crate::core::{Command, Core};
use crate::persist::{SavedFile, StorePort};
use crate::ports::{
    ChainEntry, EnginePort, EngineReport, EngineTrack, Expanded, LibraryPort, PluginPort, Resolved,
};
use crate::state::{AudioSettings, Change, EntryId, ParamValue, SlotId, TrackRef};

/// An instruction the fake engine was given.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Play(EntryId),
    /// Play from a number of frames into the track.
    PlayFrom(EntryId, u64),
    SetNext(Option<EntryId>),
    Pause,
    Resume,
    Seek(u64),
    Stop,
    SetVolume(f32),
    SetMuted(bool),
    SetAudio(AudioSettings),
    ListDevices,
    Prepare {
        slot: u64,
        plugin: String,
        params: Vec<ParamValue>,
        state: Option<Vec<u8>>,
    },
    Discard(u64),
    /// The chain's slots in order, each with its bypass switch.
    SetChain(Vec<(u64, bool)>),
    SetSlotParam(u64, u32, ParamValue),
    SetVisualizer(Option<String>, Vec<ParamValue>),
    SetVisualizerParam(u32, ParamValue),
    SetDecoderParams(String, Vec<ParamValue>),
    SetDecoderEnabled(String, bool),
    SetDecoderPreference(Vec<String>),
    Install(PathBuf),
    Remove(String),
    CarryOn,
}

/// What a test can see of the fakes and set on them.
#[derive(Default)]
pub struct Shared {
    pub calls: Vec<Call>,
    /// What the engine says its position is.
    pub position: Option<(EntryId, u64)>,
    /// The resolve requests the library was given.
    pub requests: Vec<(u64, TrackRef)>,
    /// The requests to expand sources the library was given.
    pub expansions: Vec<(u64, Vec<PathBuf>)>,
    /// The expand requests the library was told are no longer wanted.
    pub cancelled: Vec<u64>,
    /// The music folders the library was given, each time it was given
    /// them.
    pub music_folders: Vec<Vec<PathBuf>>,
    /// How many times the library was asked to scan.
    pub scans: u32,
    /// How many times the library was told that the formats may have
    /// changed.
    pub format_changes: u32,
    /// Whether the library was told to measure loudness, each time it was
    /// told.
    pub measuring: Vec<bool>,
    /// The tracks the library was told are about to be played, each time
    /// it was told.
    pub ahead: Vec<Vec<TrackRef>>,
    /// The tickets of the requests to make a slot's instance ready.
    pub prepares: Vec<(u64, SlotId)>,
    /// What the plugins in the chain want kept when the player closes.
    pub states_at_shutdown: Vec<(SlotId, Vec<u8>)>,
    /// The texts handed to the store, in order.
    pub saves: Vec<(SavedFile, String)>,
    /// How many times the store was asked to finish writing.
    pub flushes: u32,
}

/// A store that keeps what it is given where a test can see it.
pub struct FakeStore {
    pub shared: Rc<RefCell<Shared>>,
}

impl StorePort for FakeStore {
    fn save(&mut self, file: SavedFile, text: String) {
        self.shared.borrow_mut().saves.push((file, text));
    }

    fn flush(&mut self) {
        self.shared.borrow_mut().flushes += 1;
    }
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
        self.call(match track.start_frame {
            0 => Call::Play(track.entry),
            start => Call::PlayFrom(track.entry, start),
        });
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

    fn set_audio(&mut self, audio: &AudioSettings) {
        self.call(Call::SetAudio(audio.clone()));
    }

    fn list_devices(&mut self) {
        self.call(Call::ListDevices);
    }

    fn sample_rate(&self) -> Option<u32> {
        Some(48_000)
    }

    fn position(&self) -> Option<(EntryId, u64)> {
        self.shared.borrow().position
    }
}

impl PluginPort for FakeEngine {
    fn prepare(
        &mut self,
        ticket: u64,
        slot: SlotId,
        plugin: &str,
        params: &[ParamValue],
        state: Option<&[u8]>,
    ) {
        self.shared.borrow_mut().prepares.push((ticket, slot));
        self.call(Call::Prepare {
            slot: slot.0,
            plugin: plugin.to_owned(),
            params: params.to_vec(),
            state: state.map(<[u8]>::to_vec),
        });
    }

    fn discard(&mut self, slot: SlotId) {
        self.call(Call::Discard(slot.0));
    }

    fn set_chain(&mut self, chain: &[ChainEntry]) {
        self.call(Call::SetChain(
            chain
                .iter()
                .map(|entry| (entry.slot.0, entry.bypassed))
                .collect(),
        ));
    }

    fn set_slot_param(&mut self, slot: SlotId, index: u32, value: ParamValue) {
        self.call(Call::SetSlotParam(slot.0, index, value));
    }

    fn set_visualizer(&mut self, plugin: Option<&str>, params: &[ParamValue]) {
        self.call(Call::SetVisualizer(
            plugin.map(str::to_owned),
            params.to_vec(),
        ));
    }

    fn set_visualizer_param(&mut self, index: u32, value: ParamValue) {
        self.call(Call::SetVisualizerParam(index, value));
    }

    fn set_decoder_params(&mut self, plugin: &str, params: &[ParamValue]) {
        self.call(Call::SetDecoderParams(plugin.to_owned(), params.to_vec()));
    }

    fn set_decoder_enabled(&mut self, plugin: &str, enabled: bool) {
        self.call(Call::SetDecoderEnabled(plugin.to_owned(), enabled));
    }

    fn set_decoder_preference(&mut self, plugins: &[String]) {
        self.call(Call::SetDecoderPreference(plugins.to_vec()));
    }

    fn install(&mut self, package: &Path) {
        self.call(Call::Install(package.to_owned()));
    }

    fn remove(&mut self, plugin: &str) {
        self.call(Call::Remove(plugin.to_owned()));
    }

    fn carry_on(&mut self) {
        self.call(Call::CarryOn);
    }

    fn take_states(&mut self) -> Vec<(SlotId, Vec<u8>)> {
        std::mem::take(&mut self.shared.borrow_mut().states_at_shutdown)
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

    fn expand(&mut self, ticket: u64, sources: &[PathBuf]) {
        self.shared
            .borrow_mut()
            .expansions
            .push((ticket, sources.to_vec()));
    }

    fn cancel(&mut self, ticket: u64) {
        self.shared.borrow_mut().cancelled.push(ticket);
    }

    fn set_music_folders(&mut self, folders: &[PathBuf]) {
        self.shared
            .borrow_mut()
            .music_folders
            .push(folders.to_vec());
    }

    fn scan_music_folders(&mut self) {
        self.shared.borrow_mut().scans += 1;
    }

    fn formats_changed(&mut self) {
        self.shared.borrow_mut().format_changes += 1;
    }

    fn measure_loudness(&mut self, on: bool) {
        self.shared.borrow_mut().measuring.push(on);
    }

    fn about_to_play(&mut self, tracks: &[TrackRef]) {
        self.shared.borrow_mut().ahead.push(tracks.to_vec());
    }
}

/// A core over the fakes, with a subscriber.
pub struct Rig {
    pub core: Core<FakeEngine, FakeLibrary>,
    pub shared: Rc<RefCell<Shared>>,
    pub changes: Receiver<Change>,
    /// The time the core's clock shows.
    pub now: Rc<Cell<Instant>>,
}

/// A core over the fakes, what a test sees of the fakes, and its clock.
pub type Bare = (
    Core<FakeEngine, FakeLibrary>,
    Rc<RefCell<Shared>>,
    Rc<Cell<Instant>>,
);

/// A core over the fakes with nothing in it, before anything has been done
/// with it. Its clock stands still until a test moves it.
pub fn bare() -> Bare {
    let shared = Rc::new(RefCell::new(Shared::default()));
    let mut core = Core::with_seed(
        FakeEngine {
            shared: Rc::clone(&shared),
        },
        FakeLibrary {
            shared: Rc::clone(&shared),
        },
        7,
    );
    core.set_store(Box::new(FakeStore {
        shared: Rc::clone(&shared),
    }));
    let now = Rc::new(Cell::new(Instant::now()));
    let clock = Rc::clone(&now);
    core.set_clock(Box::new(move || clock.get()));
    (core, shared, now)
}

/// Subscribes to a core and makes a rig of it. The test sees what happens
/// from here on.
pub fn rig_of(
    mut core: Core<FakeEngine, FakeLibrary>,
    shared: Rc<RefCell<Shared>>,
    now: Rc<Cell<Instant>>,
) -> Rig {
    let (subscriber, changes) = mpsc::channel();
    core.subscribe(subscriber);
    let _everything = changes.recv();
    let rig = Rig {
        core,
        shared,
        changes,
        now,
    };
    rig.shared.borrow_mut().calls.clear();
    rig
}

/// A fixture path, with Unix-style root paths made drive-absolute on Windows.
/// The fixed drive keeps expectations independent of the runner's current drive.
pub fn fixture_path(path: &str) -> PathBuf {
    #[cfg(windows)]
    if path.starts_with('/') {
        return PathBuf::from("D:\\").join(path.trim_start_matches('/'));
    }
    PathBuf::from(path)
}

pub fn track(number: u32) -> TrackRef {
    TrackRef::file(format!("/music/{number}.flac"))
}

/// A core whose queue holds `tracks` tracks, as entries 1, 2, 3 and so on.
pub fn rig(tracks: u32) -> Rig {
    let (mut core, shared, now) = bare();
    core.command(Command::Enqueue((1..=tracks).map(track).collect()));
    let mut rig = rig_of(core, shared, now);
    // What setting up changed is written and out of the way.
    rig.advance(Duration::from_secs(1));
    rig.shared.borrow_mut().saves.clear();
    rig
}

impl Rig {
    /// Moves the clock on and lets the core do what is due.
    pub fn advance(&mut self, by: Duration) {
        self.now.set(self.now.get() + by);
        self.core.tick();
    }

    /// The files written since the last time this was asked.
    pub fn saved(&self) -> Vec<SavedFile> {
        std::mem::take(&mut self.shared.borrow_mut().saves)
            .into_iter()
            .map(|(file, _)| file)
            .collect()
    }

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

    /// Brings the core to playing `entry`, by way of playing that entry out
    /// of turn. The track is 100 seconds long and can be sought in.
    pub fn playing_entry(&mut self, entry: u64) {
        self.core.command(Command::PlayEntry(EntryId(entry)));
        self.found();
        self.core.report(EngineReport::TrackOpened {
            entry: EntryId(entry),
            frames: Some(4_800_000),
            sample_rate: 48_000,
            seekable: true,
        });
        self.core.report(EngineReport::TrackStarted {
            entry: EntryId(entry),
            position: 0,
        });
    }

    /// The library delivers tracks for the expand request made last.
    pub fn expanded(&mut self, tracks: Vec<TrackRef>, done: bool) {
        let ticket = self
            .shared
            .borrow()
            .expansions
            .last()
            .expect("an expand request")
            .0;
        self.core.expanded(Expanded {
            ticket,
            tracks,
            done,
        });
    }

    /// The ids of the queue's entries, in list order.
    pub fn list(&self) -> Vec<u64> {
        self.core
            .state()
            .queue
            .entries
            .iter()
            .map(|entry| entry.id.0)
            .collect()
    }

    pub fn current(&self) -> Option<u64> {
        self.core.state().transport.current.map(|entry| entry.0)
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
