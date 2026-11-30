//! What Playback Core needs of the Audio Engine and the Library.
//!
//! The core never does slow work itself. It asks through these ports, the
//! call returns at once, and the answer arrives later as a message.

use std::path::PathBuf;

use crate::state::{EntryId, TrackRef};

/// A track as the engine is asked to play it. The engine identifies it by
/// the queue entry it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineTrack {
    pub entry: EntryId,
    pub path: PathBuf,
    pub subsong: u32,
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
}

/// Tracks the Library found in sources it was asked to expand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expanded {
    pub ticket: u64,
    pub tracks: Vec<TrackRef>,
    /// Whether these are the last tracks for the request.
    pub done: bool,
}

/// The Library's answer to a resolve request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub ticket: u64,
    /// The location to open, or why the track cannot be played.
    pub result: Result<TrackRef, String>,
}
