//! Windows' System Media Transport Controls (SMTC).
//!
//! A desktop application gets SMTC through `ISystemMediaTransportControlsInterop`
//! and its own HWND, rather than through the UWP-only `GetForCurrentView`.
//! Construction happens on the window's UI thread. The resulting WinRT objects
//! are agile, so the media bridge can publish updates from its own thread.

mod taskbar;

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Foundation::{TimeSpan, TypedEventHandler, Uri};
use windows::Media::{
    AutoRepeatModeChangeRequestedEventArgs, MediaPlaybackAutoRepeatMode, MediaPlaybackStatus,
    MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs,
    ShuffleEnabledChangeRequestedEventArgs, SystemMediaTransportControls,
    SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsDisplayUpdater, SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::Streams::RandomAccessStreamReference;
use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE};
use windows::Win32::System::WinRT::{
    IActivationFactory, ISystemMediaTransportControlsInterop, RO_INIT_SINGLETHREADED,
    RoGetActivationFactory, RoInitialize, RoUninitialize,
};
use windows::core::{Error, HRESULT, HSTRING, Interface, Ref};

use self::taskbar::Taskbar;
use super::{
    Identity, LoopStatus, MediaCommand, MediaError, MediaIntegration, NowPlaying, OnCommand,
    PlaybackStatus, TrackDescription, WindowDispatcher,
};

const TICKS_PER_SECOND: u64 = 10_000_000;
const SEEK_BUTTON_MICROS: i64 = 10_000_000;

fn os<T>(result: windows::core::Result<T>) -> Result<T, MediaError> {
    result.map_err(|error| MediaError::Unavailable(error.to_string()))
}

/// WinRT must be initialized on each thread that activates or uses its
/// objects. Keep the initialization as a thread-local guard: the SMTC object
/// itself can later be dropped on a different thread, where RoUninitialize
/// for the UI thread would be wrong.
struct WinRtApartment {
    result: HRESULT,
}

impl WinRtApartment {
    #[allow(unsafe_code, reason = "RoInitialize is the Windows Runtime boundary")]
    fn new() -> Self {
        // SAFETY: the initialization constant is valid and this initializer
        // runs only on the thread owning the guard.
        let result = match unsafe { RoInitialize(RO_INIT_SINGLETHREADED) } {
            Ok(()) => HRESULT(0),
            Err(error) => error.code(),
        };
        Self { result }
    }

    fn check(&self) -> Result<(), MediaError> {
        if self.result.is_ok() || self.result == RPC_E_CHANGED_MODE {
            // RPC_E_CHANGED_MODE means another component already initialized
            // this thread with the other apartment model. WinRT is available
            // and marshals calls between apartments.
            Ok(())
        } else {
            Err(MediaError::Unavailable(
                Error::from_hresult(self.result).to_string(),
            ))
        }
    }
}

impl Drop for WinRtApartment {
    #[allow(
        unsafe_code,
        reason = "RoUninitialize balances this thread's WinRT initialization"
    )]
    fn drop(&mut self) {
        if self.result.is_ok() {
            // SAFETY: this guard is thread-local, so it is destroyed on the
            // same thread that successfully initialized WinRT, exactly once.
            unsafe { RoUninitialize() }
        }
    }
}

thread_local! {
    static WINRT_APARTMENT: WinRtApartment = WinRtApartment::new();
}

fn initialize_winrt() -> Result<(), MediaError> {
    WINRT_APARTMENT.with(WinRtApartment::check)
}

fn hwnd_of(window: &impl HasWindowHandle) -> Result<HWND, MediaError> {
    let handle = window.window_handle().map_err(|error| {
        MediaError::Unavailable(format!("the window handle is not available: {error}"))
    })?;
    match handle.as_raw() {
        RawWindowHandle::Win32(window) => Ok(HWND(window.hwnd.get() as *mut c_void)),
        _ => Err(MediaError::Unavailable(
            "the player's window is not a Win32 window".into(),
        )),
    }
}

#[allow(
    unsafe_code,
    reason = "WinRT activation and HWND interop are OS boundaries"
)]
fn controls_for_window(hwnd: HWND) -> Result<SystemMediaTransportControls, MediaError> {
    // SAFETY: the static class name is valid, and the windows crate owns and
    // releases the returned activation-factory interface.
    let factory = os(unsafe {
        RoGetActivationFactory::<IActivationFactory>(&HSTRING::from(
            "Windows.Media.SystemMediaTransportControls",
        ))
    })?;
    let interop = os(factory.cast::<ISystemMediaTransportControlsInterop>())?;
    // SAFETY: `hwnd` is the live player window supplied by its UI thread. The
    // returned SMTC interface is owned by the windows crate wrapper.
    os(unsafe { interop.GetForWindow::<SystemMediaTransportControls>(hwnd) })
}

fn time_span(duration: Duration) -> TimeSpan {
    let ticks = (duration.as_nanos() / 100).min(i64::MAX as u128) as i64;
    TimeSpan { Duration: ticks }
}

fn duration_of(span: TimeSpan) -> Duration {
    let ticks = span.Duration.max(0) as u64;
    Duration::new(
        ticks / TICKS_PER_SECOND,
        ((ticks % TICKS_PER_SECOND) * 100) as u32,
    )
}

fn seek_bounds(can_seek: bool, end: Duration, position: Duration) -> (Duration, Duration) {
    if can_seek {
        (Duration::ZERO, end)
    } else {
        // SMTC treats an empty seek range as non-seekable. Pin it to the
        // current position so Position remains valid within that range.
        (position, position)
    }
}

fn status_of(status: PlaybackStatus) -> MediaPlaybackStatus {
    match status {
        PlaybackStatus::Playing => MediaPlaybackStatus::Playing,
        PlaybackStatus::Paused => MediaPlaybackStatus::Paused,
        PlaybackStatus::Stopped => MediaPlaybackStatus::Stopped,
    }
}

fn repeat_mode_of(status: LoopStatus) -> MediaPlaybackAutoRepeatMode {
    match status {
        LoopStatus::None => MediaPlaybackAutoRepeatMode::None,
        LoopStatus::Track => MediaPlaybackAutoRepeatMode::Track,
        LoopStatus::Playlist => MediaPlaybackAutoRepeatMode::List,
    }
}

fn loop_status_of(mode: MediaPlaybackAutoRepeatMode) -> LoopStatus {
    if mode == MediaPlaybackAutoRepeatMode::Track {
        LoopStatus::Track
    } else if mode == MediaPlaybackAutoRepeatMode::List {
        LoopStatus::Playlist
    } else {
        LoopStatus::None
    }
}

fn command_for_button(button: SystemMediaTransportControlsButton) -> Option<MediaCommand> {
    if button == SystemMediaTransportControlsButton::Play {
        Some(MediaCommand::Play)
    } else if button == SystemMediaTransportControlsButton::Pause {
        Some(MediaCommand::Pause)
    } else if button == SystemMediaTransportControlsButton::Stop {
        Some(MediaCommand::Stop)
    } else if button == SystemMediaTransportControlsButton::Next {
        Some(MediaCommand::Next)
    } else if button == SystemMediaTransportControlsButton::Previous {
        Some(MediaCommand::Previous)
    } else if button == SystemMediaTransportControlsButton::FastForward {
        Some(MediaCommand::SeekBy(SEEK_BUTTON_MICROS))
    } else if button == SystemMediaTransportControlsButton::Rewind {
        Some(MediaCommand::SeekBy(-SEEK_BUTTON_MICROS))
    } else {
        None
    }
}

struct Shared {
    now: Mutex<NowPlaying>,
    on_command: OnCommand,
}

impl Shared {
    fn now(&self) -> NowPlaying {
        self.now
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_now(&self, now: &NowPlaying) {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) = now.clone();
    }

    fn send(&self, command: MediaCommand) {
        (self.on_command)(command);
    }
}

fn button_handler(
    shared: Arc<Shared>,
) -> TypedEventHandler<
    SystemMediaTransportControls,
    SystemMediaTransportControlsButtonPressedEventArgs,
> {
    TypedEventHandler::new(
        move |_: Ref<'_, SystemMediaTransportControls>,
              args: Ref<'_, SystemMediaTransportControlsButtonPressedEventArgs>| {
            if let Some(command) = command_for_button(args.ok()?.Button()?) {
                shared.send(command);
            }
            Ok(())
        },
    )
}

fn position_handler(
    shared: Arc<Shared>,
) -> TypedEventHandler<SystemMediaTransportControls, PlaybackPositionChangeRequestedEventArgs> {
    TypedEventHandler::new(
        move |_: Ref<'_, SystemMediaTransportControls>,
              args: Ref<'_, PlaybackPositionChangeRequestedEventArgs>| {
            let position = duration_of(args.ok()?.RequestedPlaybackPosition()?);
            let now = shared.now();
            if now.can_seek
                && let Some(track) = now.track.map(|track| track.id)
            {
                shared.send(MediaCommand::SetPosition { track, position });
            }
            Ok(())
        },
    )
}

fn shuffle_handler(
    shared: Arc<Shared>,
) -> TypedEventHandler<SystemMediaTransportControls, ShuffleEnabledChangeRequestedEventArgs> {
    TypedEventHandler::new(
        move |_: Ref<'_, SystemMediaTransportControls>,
              args: Ref<'_, ShuffleEnabledChangeRequestedEventArgs>| {
            shared.send(MediaCommand::SetShuffle(
                args.ok()?.RequestedShuffleEnabled()?,
            ));
            Ok(())
        },
    )
}

fn repeat_handler(
    shared: Arc<Shared>,
) -> TypedEventHandler<SystemMediaTransportControls, AutoRepeatModeChangeRequestedEventArgs> {
    TypedEventHandler::new(
        move |_: Ref<'_, SystemMediaTransportControls>,
              args: Ref<'_, AutoRepeatModeChangeRequestedEventArgs>| {
            shared.send(MediaCommand::SetLoop(loop_status_of(
                args.ok()?.RequestedAutoRepeatMode()?,
            )));
            Ok(())
        },
    )
}

#[derive(Default)]
struct EventTokens {
    button: Option<i64>,
    position: Option<i64>,
    shuffle: Option<i64>,
    repeat: Option<i64>,
}

/// The player's connection to the Windows desktop's media panel.
pub struct Smtc {
    identity: Identity,
    controls: SystemMediaTransportControls,
    updater: SystemMediaTransportControlsDisplayUpdater,
    timeline: SystemMediaTransportControlsTimelineProperties,
    shared: Arc<Shared>,
    tokens: EventTokens,
    taskbar: Option<Taskbar>,
    /// The metadata last accepted by Windows. The outer `None` means that
    /// no metadata publication has succeeded yet.
    shown_track: Option<Option<TrackDescription>>,
    /// The transport last accepted by Windows.
    shown_transport: Option<NowPlaying>,
    /// The last error for each kind of publication, to avoid repeated logs.
    errors: BTreeMap<&'static str, String>,
    com_thread: Option<std::thread::ThreadId>,
}

impl Smtc {
    /// Attaches SMTC to `window`, which must be alive on the calling UI thread.
    pub fn on_window(
        identity: Identity,
        on_command: OnCommand,
        window: &impl HasWindowHandle,
        dispatch: WindowDispatcher,
    ) -> Result<Self, MediaError> {
        let hwnd = hwnd_of(window)?;
        initialize_winrt()?;
        let controls = controls_for_window(hwnd)?;
        let updater = os(controls.DisplayUpdater())?;
        let timeline = os(SystemMediaTransportControlsTimelineProperties::new())?;
        let shared = Arc::new(Shared {
            now: Mutex::new(NowPlaying::default()),
            on_command,
        });
        let initial = NowPlaying::default();
        let mut this = Self {
            identity,
            controls,
            updater,
            timeline,
            shared,
            tokens: EventTokens::default(),
            taskbar: None,
            shown_track: None,
            shown_transport: None,
            errors: BTreeMap::new(),
            com_thread: Some(std::thread::current().id()),
        };
        os(this.show_transport(&initial))?;
        os(this.show_track(None))?;
        this.shown_transport = Some(initial);
        this.shown_track = Some(None);

        // Register through a fully constructed value so an error part-way
        // through still runs Drop and removes the handlers already added.
        let token = os(this
            .controls
            .ButtonPressed(&button_handler(Arc::clone(&this.shared))))?;
        this.tokens.button = Some(token);
        let token = os(this
            .controls
            .PlaybackPositionChangeRequested(&position_handler(Arc::clone(&this.shared))))?;
        this.tokens.position = Some(token);
        let token = os(this
            .controls
            .ShuffleEnabledChangeRequested(&shuffle_handler(Arc::clone(&this.shared))))?;
        this.tokens.shuffle = Some(token);
        let token = os(this
            .controls
            .AutoRepeatModeChangeRequested(&repeat_handler(Arc::clone(&this.shared))))?;
        this.tokens.repeat = Some(token);

        // The thumbnail toolbar is independent of SMTC. A taskbar failure
        // must not take away the working lock-screen media session.
        this.taskbar = match Taskbar::on_window(hwnd, Arc::clone(&this.shared), dispatch) {
            Ok(taskbar) => Some(taskbar),
            Err(error) => {
                eprintln!("Windows taskbar media buttons are unavailable: {error}");
                None
            }
        };
        Ok(this)
    }

    fn ensure_com(&mut self) -> Result<(), MediaError> {
        let thread = std::thread::current().id();
        if self.com_thread != Some(thread) {
            initialize_winrt()?;
            self.com_thread = Some(thread);
        }
        Ok(())
    }

    /// Reports a failed publication once, and says whether Windows accepted
    /// it. A success clears the old error so a later failure is visible too.
    fn published(&mut self, operation: &'static str, result: windows::core::Result<()>) -> bool {
        match result {
            Ok(()) => {
                self.errors.remove(operation);
                true
            }
            Err(error) => {
                let message = format!("{error} [HRESULT 0x{:08X}]", error.code().0 as u32);
                if self.errors.get(operation) != Some(&message) {
                    eprintln!("Windows SMTC {operation} publication failed: {message}");
                }
                self.errors.insert(operation, message);
                false
            }
        }
    }

    fn show_transport(&self, now: &NowPlaying) -> windows::core::Result<()> {
        // SMTC exposes the system's sound level, not an application-volume
        // command, so NowPlaying::volume has no Windows counterpart here.
        self.controls.SetIsEnabled(true)?;
        self.controls.SetPlaybackStatus(status_of(now.status))?;
        self.controls.SetIsPlayEnabled(now.can_play)?;
        self.controls.SetIsPauseEnabled(now.can_play)?;
        self.controls.SetIsStopEnabled(now.can_play)?;
        self.controls.SetIsNextEnabled(now.can_go_next)?;
        self.controls.SetIsPreviousEnabled(now.can_go_previous)?;
        self.controls.SetIsFastForwardEnabled(now.can_seek)?;
        self.controls.SetIsRewindEnabled(now.can_seek)?;
        self.controls.SetShuffleEnabled(now.shuffle)?;
        self.controls
            .SetAutoRepeatMode(repeat_mode_of(now.loop_status))
    }

    fn set_thumbnail(&self, url: &str) -> windows::core::Result<()> {
        let uri = Uri::CreateUri(&HSTRING::from(url))?;
        let thumbnail = RandomAccessStreamReference::CreateFromUri(&uri)?;
        self.updater.SetThumbnail(&thumbnail)
    }

    fn show_track(&self, track: Option<&TrackDescription>) -> windows::core::Result<()> {
        self.updater.ClearAll()?;
        if let Some(track) = track {
            self.updater.SetType(MediaPlaybackType::Music)?;
            let media_id = track
                .url
                .clone()
                .unwrap_or_else(|| format!("{}:{}", self.identity.name, track.id));
            self.updater.SetAppMediaId(&HSTRING::from(media_id))?;
            let music = self.updater.MusicProperties()?;
            music.SetTitle(&HSTRING::from(track.title.clone().unwrap_or_default()))?;
            music.SetArtist(&HSTRING::from(track.artists.join(", ")))?;
            music.SetAlbumTitle(&HSTRING::from(track.album.clone().unwrap_or_default()))?;
            if let Some(url) = &track.art_url {
                // Artwork is optional; a bad picture URL must not suppress
                // the track's title, artists, or the display update itself.
                let _ = self.set_thumbnail(url);
            }
        }
        self.updater.Update()
    }

    fn update_timeline(&self, now: &NowPlaying) -> windows::core::Result<()> {
        // EndTime must not be before Position. An unknown length uses the
        // current position until the library supplies the track's duration.
        let end = now
            .track
            .as_ref()
            .and_then(|track| track.length)
            .unwrap_or(now.position)
            .max(now.position);
        let position = now.position.min(end);
        let (min_seek, max_seek) = seek_bounds(now.can_seek, end, position);
        self.timeline.SetStartTime(time_span(Duration::ZERO))?;
        self.timeline.SetEndTime(time_span(end))?;
        self.timeline.SetMinSeekTime(time_span(min_seek))?;
        self.timeline.SetMaxSeekTime(time_span(max_seek))?;
        self.timeline.SetPosition(time_span(position))?;
        self.controls.UpdateTimelineProperties(&self.timeline)
    }
}

impl MediaIntegration for Smtc {
    fn update(&mut self, now: &NowPlaying) {
        self.shared.set_now(now);
        if let Err(error) = self.ensure_com() {
            eprintln!("{error}");
            return;
        }
        if self.shown_track.as_ref() != Some(&now.track) {
            let result = self.show_track(now.track.as_ref());
            if self.published("metadata", result) {
                self.shown_track = Some(now.track.clone());
            }
        }
        if self.shown_transport.as_ref().is_none_or(|before| {
            before.status != now.status
                || before.shuffle != now.shuffle
                || before.loop_status != now.loop_status
                || before.can_play != now.can_play
                || before.can_go_next != now.can_go_next
                || before.can_go_previous != now.can_go_previous
                || before.can_seek != now.can_seek
        }) {
            let result = self.show_transport(now);
            if self.published("transport", result) {
                self.shown_transport = Some(now.clone());
            }
        }
        // Position is not part of the change announcement on MPRIS, but SMTC
        // has a timeline that must be moved as playback advances.
        let result = self.update_timeline(now);
        self.published("timeline", result);
        if let Some(taskbar) = &self.taskbar {
            taskbar.update(now);
        }
    }

    fn seeked(&mut self, position: Duration) {
        if let Err(error) = self.ensure_com() {
            eprintln!("{error}");
            return;
        }
        let now = NowPlaying {
            position,
            ..self.shared.now()
        };
        let result = self.update_timeline(&now);
        self.published("timeline", result);
    }
}

impl Drop for Smtc {
    fn drop(&mut self) {
        let _ = self.ensure_com();
        let _ = self.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed);
        let _ = self.controls.SetIsEnabled(false);
        if let Some(token) = self.tokens.button.take() {
            let _ = self.controls.RemoveButtonPressed(token);
        }
        if let Some(token) = self.tokens.position.take() {
            let _ = self.controls.RemovePlaybackPositionChangeRequested(token);
        }
        if let Some(token) = self.tokens.shuffle.take() {
            let _ = self.controls.RemoveShuffleEnabledChangeRequested(token);
        }
        if let Some(token) = self.tokens.repeat.take() {
            let _ = self.controls.RemoveAutoRepeatModeChangeRequested(token);
        }
    }
}

/// Releases resources that must be dropped on the window's UI thread.
pub(super) fn close_window_resources() {
    taskbar::close_window_resources();
}

#[cfg(test)]
mod tests {
    use super::*;

    // nornheim: SOFT-153
    #[test]
    fn playback_status_maps_to_the_smtc_status() {
        assert_eq!(
            status_of(PlaybackStatus::Playing),
            MediaPlaybackStatus::Playing
        );
        assert_eq!(
            status_of(PlaybackStatus::Paused),
            MediaPlaybackStatus::Paused
        );
        assert_eq!(
            status_of(PlaybackStatus::Stopped),
            MediaPlaybackStatus::Stopped
        );
    }

    // nornheim: SOFT-153
    #[test]
    fn repeat_modes_round_trip_through_smtc() {
        for status in [LoopStatus::None, LoopStatus::Track, LoopStatus::Playlist] {
            assert_eq!(loop_status_of(repeat_mode_of(status)), status);
        }
    }

    // nornheim: SOFT-153
    #[test]
    fn transport_buttons_become_their_player_commands() {
        assert_eq!(
            command_for_button(SystemMediaTransportControlsButton::Play),
            Some(MediaCommand::Play)
        );
        assert_eq!(
            command_for_button(SystemMediaTransportControlsButton::Pause),
            Some(MediaCommand::Pause)
        );
        assert_eq!(
            command_for_button(SystemMediaTransportControlsButton::Stop),
            Some(MediaCommand::Stop)
        );
        assert_eq!(
            command_for_button(SystemMediaTransportControlsButton::Next),
            Some(MediaCommand::Next)
        );
        assert_eq!(
            command_for_button(SystemMediaTransportControlsButton::Previous),
            Some(MediaCommand::Previous)
        );
    }

    // nornheim: SOFT-153
    #[test]
    fn seek_buttons_move_by_ten_seconds_in_the_requested_direction() {
        assert_eq!(
            command_for_button(SystemMediaTransportControlsButton::FastForward),
            Some(MediaCommand::SeekBy(10_000_000))
        );
        assert_eq!(
            command_for_button(SystemMediaTransportControlsButton::Rewind),
            Some(MediaCommand::SeekBy(-10_000_000))
        );
    }

    // nornheim: SOFT-153
    #[test]
    fn seekable_timeline_uses_the_whole_track_as_its_seek_range() {
        assert_eq!(
            seek_bounds(true, Duration::from_secs(300), Duration::from_secs(30),),
            (Duration::ZERO, Duration::from_secs(300))
        );
    }

    // nornheim: SOFT-153
    #[test]
    fn unseekable_timeline_pins_its_seek_range_to_the_current_position() {
        assert_eq!(
            seek_bounds(false, Duration::from_secs(300), Duration::from_secs(30),),
            (Duration::from_secs(30), Duration::from_secs(30))
        );
    }

    // nornheim: SOFT-153
    #[test]
    fn durations_convert_to_and_from_windows_ticks() {
        let span = time_span(Duration::from_millis(1500));
        assert_eq!(span.Duration, 15_000_000);
        assert_eq!(duration_of(span), Duration::from_millis(1500));
    }

    // nornheim: SOFT-153
    #[test]
    fn negative_windows_positions_become_the_start_of_the_track() {
        assert_eq!(duration_of(TimeSpan { Duration: -1 }), Duration::ZERO);
    }

    // nornheim: SOFT-153
    #[test]
    fn durations_beyond_the_windows_range_saturate() {
        assert_eq!(time_span(Duration::MAX).Duration, i64::MAX);
    }
}
