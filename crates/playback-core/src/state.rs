//! The state Playback Core owns and publishes.

use std::path::PathBuf;
use std::time::Duration;

pub use softaux_plugin_host::catalog::Origin;
pub use softaux_plugin_host::manifest::{Param, ParamKind, PluginKind, Scale};
pub use softaux_plugin_host::params::ParamValue;
pub use softaux_plugin_host::presets::Preset;

/// Where a track is: a file and, for files that hold several pieces, which
/// one. This is the identity of a track everywhere in the player.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrackRef {
    pub path: PathBuf,
    pub subsong: u32,
}

impl TrackRef {
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            subsong: 0,
        }
    }
}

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

/// Something the listener should be told that is not a state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// An entry could not be played.
    Unplayable { entry: EntryId, reason: String },
    /// Playback stopped because this many entries in a row could not be
    /// played.
    StoppedAfterFailures { failures: u32 },
    /// A plugin in the chain was switched off.
    PluginSwitchedOff {
        slot: SlotId,
        plugin: String,
        reason: String,
    },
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
    Notice(Notice),
}
