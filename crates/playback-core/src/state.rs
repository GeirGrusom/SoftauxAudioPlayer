//! The state Playback Core owns and publishes.

use std::path::PathBuf;
use std::time::Duration;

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
}

/// Everything Playback Core owns.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct State {
    pub transport: Transport,
    pub queue: Queue,
    pub output: Output,
}

/// What a subscriber is sent: all of the state when it subscribes, and from
/// then on the part that changed, whole.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Everything(State),
    Transport(Transport),
    Queue(Queue),
    Output(Output),
    Notice(Notice),
}
