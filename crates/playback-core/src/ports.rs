//! What Playback Core needs of the Audio Engine and the Library.
//!
//! The core never does slow work itself. It asks through these ports, the
//! call returns at once, and the answer arrives later as a message.

use std::path::{Path, PathBuf};

use crate::state::{
    AudioSettings, ChainLoad, DropoutCause, EntryId, FolderStatus, OutputDevice, ParamValue,
    Plugins, SlotId, TrackRef,
};

/// A track as the engine is asked to play it. The engine identifies it by
/// the queue entry it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineTrack {
    pub entry: EntryId,
    pub path: PathBuf,
    pub subsong: u32,
    /// Where in the track to start, in frames at the pipeline's rate.
    pub start_frame: u64,
}

/// The instructions Playback Core gives the Audio Engine. None of them waits.
pub trait EnginePort {
    /// Plays `track` now, in place of whatever is playing.
    fn play(&mut self, track: EngineTrack);
    /// Sets the track that follows the current one without a gap, or none.
    fn set_next(&mut self, track: Option<EngineTrack>);
    fn pause(&mut self);
    fn resume(&mut self);
    /// Moves to `frames` frames into the track being heard, at the
    /// pipeline's rate.
    fn seek(&mut self, frames: u64);
    fn stop(&mut self);
    fn set_volume(&mut self, volume: f32);
    fn set_muted(&mut self, muted: bool);
    /// Sets the output up: the device, the buffer's length, and how
    /// ReplayGain is applied. What is as it was is left alone.
    fn set_audio(&mut self, audio: &AudioSettings);
    /// Asks which output devices there are. They come back in a report.
    fn list_devices(&mut self);
    /// The pipeline's sample rate, while there is an output device.
    fn sample_rate(&self) -> Option<u32>;
    /// The entry being heard and the frames into it, at the pipeline's rate.
    fn position(&self) -> Option<(EntryId, u64)>;
}

/// What the Audio Engine reports to Playback Core.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineReport {
    /// A track's file has been opened. `frames` is its length at
    /// `sample_rate`, when it has one.
    TrackOpened {
        entry: EntryId,
        frames: Option<u64>,
        sample_rate: u32,
        seekable: bool,
    },
    /// The listener now hears this track, from `position` frames into it at
    /// the pipeline's rate.
    TrackStarted { entry: EntryId, position: u64 },
    /// The listener now hears `to`, which followed `from` without a gap.
    TrackBoundary { from: EntryId, to: EntryId },
    /// A track could not be opened, or stopped before its end.
    TrackFailed { entry: EntryId, reason: String },
    /// The last audio has been heard.
    EndOfAudio,
    /// The output devices there are to choose from.
    Devices(Vec<OutputDevice>),
    /// No audio output could be opened at start, and why. The engine runs
    /// on an output that plays to nobody.
    NoOutput { reason: String },
    /// The output ran out of audio for a moment.
    Dropout(DropoutCause),
    /// Something about plugins.
    Plugin(PluginReport),
}

/// One slot of the chain as the engine is to run it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChainEntry {
    pub slot: SlotId,
    pub bypassed: bool,
}

/// The instructions Playback Core gives about plugins: to the Plugin Host,
/// and through it to the Audio Engine and the Visualization Host. None of
/// them waits; what takes time is answered with a [`PluginReport`].
///
/// Parameter values are given in the order of the plugin's parameters.
pub trait PluginPort {
    /// Makes an instance of a DSP plugin ready for the current output
    /// format, for a chain slot. Answered with [`PluginReport::Prepared`].
    /// The instance is kept until it is put in the chain or discarded.
    fn prepare(
        &mut self,
        ticket: u64,
        slot: SlotId,
        plugin: &str,
        params: &[ParamValue],
        state: Option<&[u8]>,
    );
    /// An instance made ready for `slot`, or being made ready, is not
    /// wanted.
    fn discard(&mut self, slot: SlotId);
    /// Gives the engine the complete chain: its slots in order. Every slot
    /// named has an instance, from `prepare` or already in the chain.
    fn set_chain(&mut self, chain: &[ChainEntry]);
    fn set_slot_param(&mut self, slot: SlotId, index: u32, value: ParamValue);
    /// Chooses the visualizer that draws, or none.
    fn set_visualizer(&mut self, plugin: Option<&str>, params: &[ParamValue]);
    /// Changes a parameter of the visualizer that draws.
    fn set_visualizer_param(&mut self, index: u32, value: ParamValue);
    fn set_decoder_params(&mut self, plugin: &str, params: &[ParamValue]);
    fn set_decoder_enabled(&mut self, plugin: &str, enabled: bool);
    /// The decoders in the listener's order of preference.
    fn set_decoder_preference(&mut self, plugins: &[String]);
    /// Installs a plugin from a package file. Answered with
    /// [`PluginReport::Scanned`] or [`PluginReport::InstallFailed`].
    fn install(&mut self, package: &Path);
    /// Removes an installed plugin. Answered with [`PluginReport::Scanned`]
    /// or [`PluginReport::RemoveFailed`].
    fn remove(&mut self, plugin: &str);
    /// Resumes what was playing when the output device was reopened.
    fn carry_on(&mut self);
    /// Takes the instances out of the chain and returns the state each
    /// plugin wants kept. Used when the player closes; it may wait a moment
    /// for the engine to let go of them.
    fn take_states(&mut self) -> Vec<(SlotId, Vec<u8>)>;
}

/// What the Plugin Host, and the engine about plugins, report.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginReport {
    /// The plugin directories have been looked through: at start, and after
    /// a plugin was installed or removed.
    Scanned(Plugins),
    /// The answer to a `prepare`.
    Prepared {
        ticket: u64,
        slot: SlotId,
        result: Result<(), String>,
    },
    /// The engine took a slot's plugin out of service for how it behaved.
    SlotFault {
        slot: SlotId,
        reason: String,
    },
    /// The state a slot's plugin saved, taken when its instance left the
    /// chain.
    SlotState {
        slot: SlotId,
        state: Vec<u8>,
    },
    /// The output device was opened again. The chain is empty and playback
    /// is on hold until `carry_on`. When the format changed, every instance
    /// made ready before is gone.
    OutputReopened {
        format_changed: bool,
    },
    /// The visualizer that draws could not be started, or was stopped.
    VisualizerStopped {
        reason: String,
    },
    /// How hard the chain is working. Reported about once a second.
    ChainLoad(ChainLoad),
    InstallFailed {
        package: PathBuf,
        reason: String,
    },
    RemoveFailed {
        plugin: String,
        reason: String,
    },
}

/// Requests to the Library, answered later with messages.
pub trait LibraryPort {
    /// Asks whether `track` is there and can be read. `ticket` comes back
    /// with the answer, a [`Resolved`].
    fn resolve(&mut self, ticket: u64, track: &TrackRef);
    /// Asks for the tracks in files and folders. They come back in the
    /// order they are to be queued, as one or more [`Expanded`] carrying
    /// `ticket`, so that a large folder can start playing before all of it
    /// has been walked.
    fn expand(&mut self, ticket: u64, sources: &[PathBuf]);
    /// The tracks asked for with `ticket` are no longer wanted.
    fn cancel(&mut self, ticket: u64);
    /// These are the listener's music folders, all of them. The Library
    /// brings the library in line with them, and says how it goes with a
    /// [`FolderReport`] for each and with the [`Scan`]'s progress.
    fn set_music_folders(&mut self, folders: &[PathBuf]);
    /// Asks for the music folders to be looked through again now.
    fn scan_music_folders(&mut self);
    /// The decoders in use may be others than they were, and with them the
    /// files that can be played. The Library looks through the music
    /// folders again if they are.
    fn formats_changed(&mut self);
    /// Sets whether the Library measures how loud tracks are: it does
    /// while volume normalization is on. How far it has come is told with
    /// a [`Measuring`].
    fn measure_loudness(&mut self, on: bool);
    /// Names the tracks that are about to be played, in the order they
    /// will be. The Library measures them before any other.
    fn about_to_play(&mut self, tracks: &[TrackRef]);
}

/// Something the Library says of one of the music folders it was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderReport {
    pub folder: PathBuf,
    pub news: FolderNews,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderNews {
    /// What is known of the folder's contents.
    Status(FolderStatus),
    /// Changes in the folder are noticed while the player runs.
    Watched,
    /// Changes in the folder, or in part of it, are not noticed while the
    /// player runs, and why.
    Unwatched(String),
}

/// Tracks the Library found in sources it was asked to expand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expanded {
    pub ticket: u64,
    pub tracks: Vec<TrackRef>,
    /// Whether these are the last tracks for the request.
    pub done: bool,
}

/// The Library's database could not be read when the player started. It was
/// moved out of the way and a new one made, which the Library fills from the
/// files again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRemade {
    /// Where the database that could not be read is now.
    pub moved_to: PathBuf,
    pub reason: String,
}

/// The Library's answer to a resolve request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub ticket: u64,
    /// The location to open, or why the track cannot be played.
    pub result: Result<TrackRef, String>,
}
