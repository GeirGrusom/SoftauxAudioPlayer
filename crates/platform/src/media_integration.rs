//! Media keys and the desktop's now-playing panel.
//!
//! The interface the player publishes track, state and position through and
//! receives transport commands from. On Linux that is MPRIS over D-Bus. On
//! Windows, SMTC provides the system media session and `ITaskbarList3` the
//! buttons below the player's taskbar thumbnail, both for its own window. On
//! other systems there is no implementation yet and [`start`] says so.

#[cfg(target_os = "windows")]
use std::sync::Arc;
use std::time::Duration;

#[cfg(target_os = "linux")]
pub mod mpris;
#[cfg(target_os = "windows")]
mod smtc;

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
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NowPlaying {
    pub status: PlaybackStatus,
    pub track: Option<TrackDescription>,
    pub position: Duration,
    /// Linear, 0 to 1.
    pub volume: f64,
    pub shuffle: bool,
    pub loop_status: LoopStatus,
    pub can_play: bool,
    pub can_go_next: bool,
    pub can_go_previous: bool,
    pub can_seek: bool,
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

/// Work that must run on the thread that owns the player's window.
#[cfg(target_os = "windows")]
pub type WindowCall = Box<dyn FnOnce() + Send + 'static>;

/// Posts work to the thread that owns the player's window.
#[cfg(target_os = "windows")]
pub type WindowDispatcher =
    Arc<dyn Fn(WindowCall) -> Result<(), MediaError> + Send + Sync + 'static>;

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

/// Starts Windows' media integration for the player's own window.
///
/// The window must be the live Win32 window on whose UI thread this is called.
/// SMTC cannot be attached to a desktop app before that window exists.
/// `dispatch` posts taskbar work to that same thread.
#[cfg(target_os = "windows")]
pub fn start_for_window(
    identity: Identity,
    on_command: OnCommand,
    window: &impl raw_window_handle::HasWindowHandle,
    dispatch: WindowDispatcher,
) -> Result<Box<dyn MediaIntegration + Send>, MediaError> {
    Ok(Box::new(smtc::Smtc::on_window(
        identity, on_command, window, dispatch,
    )?))
}

/// Releases window-thread resources after the UI event loop returns.
/// Call this on the window's UI thread before dropping the window itself.
#[cfg(target_os = "windows")]
pub fn close_window_resources() {
    smtc::close_window_resources();
}
