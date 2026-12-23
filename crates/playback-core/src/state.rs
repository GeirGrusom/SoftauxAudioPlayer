//! The state Playback Core owns and publishes.

use std::path::PathBuf;
use std::time::Duration;

pub use softaux_library::TrackRef;
pub use softaux_plugin_host::catalog::Origin;
pub use softaux_plugin_host::credits::Work;
pub use softaux_plugin_host::manifest::{Param, ParamKind, PluginKind, Scale};
pub use softaux_plugin_host::params::ParamValue;
pub use softaux_plugin_host::presets::Preset;

/// Identifies a queue entry for as long as the player runs. The same track
/// queued twice is two entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntryId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEntry {
    pub id: EntryId,
    pub track: TrackRef,
    /// Why the entry could not be played, once playing it has failed.
    pub unplayable: Option<String>,
}

/// What happens when the play order runs out, or a track ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repeat {
    /// Playback stops after the last entry.
    #[default]
    Off,
    /// The play order starts again after the last entry.
    All,
    /// The current track plays again when it ends.
    One,
}

/// The queue: its entries in list order, and how they are played.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Queue {
    pub entries: Vec<QueueEntry>,
    /// Entries play in a random order instead of list order.
    pub shuffle: bool,
    pub repeat: Repeat,
}

impl Queue {
    pub fn position_of(&self, id: EntryId) -> Option<usize> {
        self.entries.iter().position(|entry| entry.id == id)
    }

    pub fn entry(&self, id: EntryId) -> Option<&QueueEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlayState {
    #[default]
    Stopped,
    /// A track has been asked for and is not heard yet.
    Loading,
    Playing,
    Paused,
}

/// What is playing and how.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Transport {
    pub state: PlayState,
    /// The entry that is playing, or would play.
    pub current: Option<EntryId>,
    /// How far into the current track playback is.
    pub position: Duration,
    /// The length of the current track, when it has one.
    pub duration: Option<Duration>,
    /// Whether the current track can be sought in.
    pub seekable: bool,
}

/// The listener's output settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    /// Linear, 0 to 1.
    pub volume: f32,
    pub muted: bool,
}

impl Default for Output {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
        }
    }
}

/// What a dropout is put down to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropoutCause {
    /// The plugin in this chain slot took longer than real time.
    Slot(SlotId),
    /// The decoder plugin with this id is slower than real time.
    Decoder(String),
    /// Neither: the machine was busy, or reading the file stalled.
    System,
}

/// Something the listener should be told that is not a state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// An entry could not be played.
    Unplayable { entry: EntryId, reason: String },
    /// Playback stopped because this many entries in a row could not be
    /// played.
    StoppedAfterFailures { failures: u32 },
    /// The output ran out of audio for a moment, and what it is put down
    /// to: a chain slot that was too slow, a decoder, or the machine.
    Dropout(DropoutCause),
    /// A plugin in the chain was switched off.
    PluginSwitchedOff {
        slot: SlotId,
        plugin: String,
        reason: String,
    },
    /// No decoder plugin is installed, so no file can be played.
    NoFormats,
    /// No audio output could be opened when the player started. It runs
    /// without sound.
    NoAudioOutput { reason: String },
    /// The visualizer could not be started, or was stopped.
    VisualizerStopped { plugin: String, reason: String },
    /// A plugin package could not be installed.
    PluginInstallFailed { package: PathBuf, reason: String },
    /// A plugin could not be removed.
    PluginRemoveFailed { plugin: String, reason: String },
    /// A file of saved state could not be read. It was moved aside and the
    /// player started without what it held.
    SavedStateUnreadable {
        file: PathBuf,
        moved_to: Option<PathBuf>,
        reason: String,
    },
    /// The library's database could not be read. It was moved aside, and
    /// the library is being made again from the music files.
    LibraryRemade { moved_to: PathBuf, reason: String },
    /// Changes in a music folder, or in part of it, are not noticed while
    /// the player runs. They are found when it is next looked through.
    MusicFolderUnwatched { folder: PathBuf, reason: String },
}

/// Identifies a slot of the DSP chain for as long as the slot exists,
/// across restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SlotId(pub u64);

/// What a chain slot is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotStatus {
    /// An instance of the plugin is being made ready.
    Preparing,
    /// The plugin processes the audio.
    Active,
    /// The listener has bypassed the plugin.
    Bypassed,
    /// The plugin could not be made ready, or was switched off for how it
    /// behaved. It stays off until the listener enables it again.
    SwitchedOff(String),
    /// The plugin is not installed. The slot keeps its settings for when it
    /// is.
    Missing,
}

/// How hard the chain is working: the time it takes as a share of real
/// time, 1 being all of it, and the slot that takes the most.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ChainLoad {
    pub total: f32,
    pub slowest: Option<(SlotId, f32)>,
}

/// Parameter values by parameter id.
pub type ParamValues = Vec<(String, ParamValue)>;

/// One slot of the DSP chain.
#[derive(Debug, Clone, PartialEq)]
pub struct ChainSlot {
    pub id: SlotId,
    /// The plugin's id.
    pub plugin: String,
    /// The version of the plugin the slot was last made ready with.
    pub version: String,
    pub params: ParamValues,
    /// The listener's bypass switch.
    pub bypassed: bool,
    pub status: SlotStatus,
}

/// Which of a track's stored loudness adjustments is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplayGainMode {
    #[default]
    Off,
    /// Each track at the same loudness.
    Track,
    /// Each album at the same loudness, its tracks as they were mastered
    /// against each other.
    Album,
}

/// The shortest and longest the rendered-audio buffer can be set, in
/// milliseconds.
pub const BUFFER_MS: std::ops::RangeInclusive<u32> = 50..=500;

/// The quietest and loudest level tracks can be normalized to, in LUFS.
pub const LEVEL_LUFS: std::ops::RangeInclusive<f32> = -24.0..=-8.0;

/// The level tracks are normalized to until the listener chooses another,
/// in LUFS. It is the one most streaming services use.
pub const DEFAULT_LEVEL_LUFS: f32 = -14.0;

/// How the listener has set the output up.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioSettings {
    /// The id of the output device chosen, or `None` for the system's
    /// default.
    pub device: Option<String>,
    /// The length of the rendered-audio buffer, in milliseconds. Longer
    /// rides out more, shorter makes controls answer sooner.
    pub buffer_ms: u32,
    pub replay_gain: ReplayGainMode,
    /// The level tracks are normalized to, in LUFS.
    pub level_lufs: f32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            device: None,
            buffer_ms: 150,
            replay_gain: ReplayGainMode::Off,
            level_lufs: DEFAULT_LEVEL_LUFS,
        }
    }
}

impl AudioSettings {
    /// The settings with every value brought into its range.
    pub fn fitted(mut self) -> Self {
        self.buffer_ms = self.buffer_ms.clamp(*BUFFER_MS.start(), *BUFFER_MS.end());
        self.level_lufs = if self.level_lufs.is_finite() {
            self.level_lufs
                .clamp(*LEVEL_LUFS.start(), *LEVEL_LUFS.end())
        } else {
            DEFAULT_LEVEL_LUFS
        };
        self
    }
}

/// An output device there is to choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevice {
    /// Identifies the device across runs.
    pub id: String,
    pub name: String,
    /// Whether it is the one the system uses by default.
    pub is_default: bool,
}

/// An installed plugin, as much of it as the rest of the player needs.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: PluginKind,
    pub origin: Origin,
    pub author: Option<String>,
    pub description: Option<String>,
    /// The text of the licence that came in the plugin's package.
    pub license: Option<String>,
    /// The works of others the plugin says it contains.
    pub works: Vec<Work>,
    pub params: Vec<Param>,
    /// The presets that ship with the plugin.
    pub presets: Vec<Preset>,
    /// For a decoder, the file name extensions it reads.
    pub extensions: Vec<String>,
    /// For a decoder, the media types it reads.
    pub media_types: Vec<String>,
}

/// A package in a plugin directory that could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedPackage {
    pub path: PathBuf,
    pub reason: String,
}

/// What the Plugin Host found in the plugin directories.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Plugins {
    pub installed: Vec<PluginInfo>,
    pub rejected: Vec<RejectedPackage>,
}

impl Plugins {
    pub fn get(&self, id: &str) -> Option<&PluginInfo> {
        self.installed.iter().find(|plugin| plugin.id == id)
    }
}

/// The listener's settings for one plugin that is not in the chain.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginSettings {
    pub plugin: String,
    pub params: ParamValues,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Visualizer {
    /// The id of the visualizer plugin that draws, if one is chosen.
    pub selected: Option<String>,
    /// Whether the visualization is shown.
    pub shown: bool,
    /// Parameter values of every visualizer the listener has set any for.
    pub settings: Vec<PluginSettings>,
}

/// The listener's settings for one decoder plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct DecoderConfig {
    pub plugin: String,
    pub enabled: bool,
    pub params: ParamValues,
}

/// The presets the listener has saved for one plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginPresets {
    pub plugin: String,
    pub presets: Vec<Preset>,
}

/// What the listener can set that is not part of anything else.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Settings {
    /// What the user interface asks to have kept, such as the window's
    /// size and the pane that is open, by key in key order. Playback Core
    /// keeps the values without reading them.
    pub ui: Vec<(String, String)>,
}

impl Settings {
    pub fn ui(&self, key: &str) -> Option<&str> {
        self.ui
            .iter()
            .find(|(existing, _)| existing == key)
            .map(|(_, value)| value.as_str())
    }
}

/// What is known of a music folder's contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FolderStatus {
    /// The Library has not looked at it yet.
    #[default]
    Pending,
    /// It was read, and what is in it is in the library.
    Read,
    /// It could not be reached. What was in it stays in the library, shown
    /// as not available.
    Missing,
}

/// A folder the listener has named as holding their music.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MusicFolder {
    pub path: PathBuf,
    /// As the Library last said. Not saved.
    pub status: FolderStatus,
    /// Why changes in the folder, or in part of it, are not noticed while
    /// the player runs. `None` when they are. Not saved.
    pub unwatched: Option<String>,
}

impl MusicFolder {
    /// A folder the Library has said nothing about yet. The path is kept
    /// part by part, so that "/music/" and "/music" are one folder: the
    /// Library finds a file by the folder it is in, and a folder named
    /// with a stroke at its end would not be the folder its files are in.
    pub fn new(path: PathBuf) -> Self {
        Self {
            path: path.components().collect(),
            status: FolderStatus::Pending,
            unwatched: None,
        }
    }
}

/// What the Library is doing to bring the library in line with the music
/// folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scan {
    #[default]
    Idle,
    /// Looking through the folders for what has changed.
    Walking,
    /// Reading the files that are new or have changed.
    Reading { read: u64, left: u64 },
}

/// How far the Library has come with measuring how loud the library's
/// tracks are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Measuring {
    /// Tracks measured, or tried.
    pub measured: u64,
    /// Tracks that are to be measured, those included.
    pub of: u64,
}

/// Everything Playback Core owns.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct State {
    pub transport: Transport,
    pub queue: Queue,
    pub output: Output,
    /// The DSP chain's slots, in the order the audio passes through them.
    pub chain: Vec<ChainSlot>,
    pub visualizer: Visualizer,
    /// The decoders in the listener's order of preference, where two read
    /// the same format.
    pub decoders: Vec<DecoderConfig>,
    pub plugins: Plugins,
    /// The listener's presets.
    pub presets: Vec<PluginPresets>,
    pub settings: Settings,
    pub audio: AudioSettings,
    /// The output devices there are, as last reported.
    pub devices: Vec<OutputDevice>,
    /// How hard the chain is working, as last reported.
    pub chain_load: ChainLoad,
    /// The folders the listener's music is in, in the order they were
    /// named.
    pub music_folders: Vec<MusicFolder>,
    /// What the Library is doing about them, as last reported.
    pub scan: Scan,
    /// How far the Library has come with measuring loudness, as last
    /// reported.
    pub measuring: Measuring,
}

impl State {
    /// Takes in a change, so that a subscriber's copy of the state follows
    /// the core's.
    pub fn apply(&mut self, change: &Change) {
        match change {
            Change::Everything(state) => *self = (**state).clone(),
            Change::Transport(transport) => self.transport = transport.clone(),
            Change::Queue(queue) => self.queue = queue.clone(),
            Change::Output(output) => self.output = output.clone(),
            Change::Chain(chain) => self.chain.clone_from(chain),
            Change::Visualizer(visualizer) => self.visualizer = visualizer.clone(),
            Change::Decoders(decoders) => self.decoders.clone_from(decoders),
            Change::Plugins(plugins) => self.plugins = plugins.clone(),
            Change::Presets(presets) => self.presets.clone_from(presets),
            Change::Settings(settings) => self.settings = settings.clone(),
            Change::Audio(audio) => self.audio = audio.clone(),
            Change::Devices(devices) => self.devices.clone_from(devices),
            Change::ChainLoad(load) => self.chain_load = *load,
            Change::MusicFolders(folders) => self.music_folders.clone_from(folders),
            Change::Scan(scan) => self.scan = *scan,
            Change::Measuring(measuring) => self.measuring = *measuring,
            Change::Notice(_) => {}
        }
    }
}

/// What a subscriber is sent: all of the state when it subscribes, and from
/// then on the part that changed, whole.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Everything(Box<State>),
    Transport(Transport),
    Queue(Queue),
    Output(Output),
    Chain(Vec<ChainSlot>),
    Visualizer(Visualizer),
    Decoders(Vec<DecoderConfig>),
    Plugins(Plugins),
    Presets(Vec<PluginPresets>),
    Settings(Settings),
    Audio(AudioSettings),
    Devices(Vec<OutputDevice>),
    ChainLoad(ChainLoad),
    MusicFolders(Vec<MusicFolder>),
    Scan(Scan),
    Measuring(Measuring),
    Notice(Notice),
}
