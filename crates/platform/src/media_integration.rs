//! Media keys and the desktop's now-playing panel.
//!
//! The interface the player publishes track, state and position through and
//! receives transport commands from. On Linux that is MPRIS over D-Bus. On
//! other systems there is no implementation yet and [`start`] says so.

use std::time::Duration;

#[cfg(target_os = "linux")]
pub mod mpris;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlaybackStatus {
    Playing,
    Paused,
    #[default]
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoopStatus {
    /// Playback stops at the end of the queue.
    #[default]
    None,
    /// The current track repeats.
    Track,
    /// The queue repeats.
    Playlist,
}

/// The track the listener hears, as a desktop panel shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrackDescription {
    /// Identifies the track among those of this session.
    pub id: u64,
    pub title: Option<String>,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub length: Option<Duration>,
    /// Where the track is, as a URL.
    pub url: Option<String>,
    /// Where a picture for the track is, as a URL.
    pub art_url: Option<String>,
}

/// What the desktop is told about playback.
#[derive(Debug, Clone, PartialEq)]
pub struct NowPlaying {
    pub status: PlaybackStatus,
    pub track: Option<TrackDescription>,
    pub position: Duration,
    /// Linear, 0 to 1.
    pub volume: f64,
    /// How fast the position moves: 1 is as the clock does.
    pub rate: f64,
    /// The slowest and the fastest rate that can be set. Both are 1 when
    /// the rate cannot be changed.
    pub minimum_rate: f64,
    pub maximum_rate: f64,
    pub shuffle: bool,
    pub loop_status: LoopStatus,
    pub can_play: bool,
    pub can_go_next: bool,
    pub can_go_previous: bool,
    pub can_seek: bool,
}

impl Default for NowPlaying {
    fn default() -> Self {
        Self {
            status: PlaybackStatus::default(),
            track: None,
            position: Duration::ZERO,
            volume: 0.0,
            rate: 1.0,
            minimum_rate: 1.0,
            maximum_rate: 1.0,
            shuffle: false,
            loop_status: LoopStatus::default(),
            can_play: false,
            can_go_next: false,
            can_go_previous: false,
            can_seek: false,
        }
    }
}

/// What the desktop asks of the player.
#[derive(Debug, Clone, PartialEq)]
pub enum MediaCommand {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    /// Move by this many microseconds, backwards when negative.
    SeekBy(i64),
    /// Move to a position in the track with this id. To be ignored when
    /// another track is current by now.
    SetPosition {
        track: u64,
        position: Duration,
    },
    SetVolume(f64),
    /// Play this many times as fast as the clock.
    SetRate(f64),
    SetShuffle(bool),
    SetLoop(LoopStatus),
    /// Play what is at this URL.
    OpenUri(String),
    /// Bring the player's window to the front.
    Raise,
    Quit,
}

/// How the player presents itself to the desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// A short name made of letters and digits, unique to the application.
    pub name: String,
    /// The name shown to people.
    pub title: String,
    /// The name of the application's desktop entry, without `.desktop`.
    pub desktop_entry: String,
    /// The media types the player can open.
    pub mime_types: Vec<String>,
}

/// Called with what the desktop asks for, on a thread of the integration's.
pub type OnCommand = Box<dyn Fn(MediaCommand) + Send + Sync>;

/// The desktop's view of playback.
pub trait MediaIntegration {
    /// Tells the desktop what is playing. What changed since the last time
    /// is announced.
    fn update(&mut self, now: &NowPlaying);
    /// Tells the desktop that the position jumped, as after a seek.
    fn seeked(&mut self, position: Duration);
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    #[error("media integration is not implemented for this operating system")]
    Unsupported,
    #[error("the desktop's media integration could not be reached: {0}")]
    Unavailable(String),
}

/// Starts the media integration of the operating system.
#[cfg(target_os = "linux")]
pub fn start(
    identity: Identity,
    on_command: OnCommand,
) -> Result<Box<dyn MediaIntegration + Send>, MediaError> {
    Ok(Box::new(mpris::Mpris::on_session_bus(
        identity, on_command,
    )?))
}

/// Starts the media integration of the operating system.
#[cfg(not(target_os = "linux"))]
pub fn start(
    _identity: Identity,
    _on_command: OnCommand,
) -> Result<Box<dyn MediaIntegration + Send>, MediaError> {
    Err(MediaError::Unsupported)
}
