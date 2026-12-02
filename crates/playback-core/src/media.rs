//! Playback as the operating system's media integration sees it: media keys
//! and the desktop's now-playing panel.
//!
//! The integration is a subscriber like the user interface, and what it asks
//! for becomes the same commands. This module knows the platform-neutral
//! interface only; which operating system is behind it is decided by whoever
//! starts the bridge.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use softaux_platform::media_integration::{
    LoopStatus, MediaCommand, MediaError, MediaIntegration, NowPlaying, OnCommand, PlaybackStatus,
    TrackDescription,
};

use crate::control::Message;
use crate::core::{Command, Place};
use crate::state::{Change, EntryId, MAX_TEMPO, MIN_TEMPO, PlayState, Repeat, State};

/// How far the position may move between two looks at it before it counts
/// as a jump the desktop is told about.
const JUMP: Duration = Duration::from_secs(2);

/// What the desktop asks of the application around playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppRequest {
    /// Bring the window to the front.
    Raise,
    Quit,
}

/// A file's location as a `file://` URL.
pub fn file_url(path: &Path) -> String {
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    };
    #[cfg(not(unix))]
    let bytes = path.to_string_lossy().replace('\\', "/").into_bytes();
    let mut url = String::from("file://");
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            url.push(char::from(byte));
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

/// The file a `file://` URL names.
pub fn path_of_url(url: &str) -> Option<PathBuf> {
    let encoded = url.strip_prefix("file://")?.as_bytes();
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut index = 0;
    while index < encoded.len() {
        if encoded[index] == b'%' {
            let hex = std::str::from_utf8(encoded.get(index + 1..index + 3)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            bytes.push(encoded[index]);
            index += 1;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(std::ffi::OsString::from_vec(bytes).into())
    }
    #[cfg(not(unix))]
    {
        Some(String::from_utf8(bytes).ok()?.into())
    }
}

/// What the desktop is told for a state.
pub fn now_playing(state: &State) -> NowPlaying {
    let transport = &state.transport;
    let track = transport
        .current
        .and_then(|current| state.queue.entry(current))
        .map(|entry| TrackDescription {
            id: entry.id.0,
            // Until the Library supplies tags, a track is known by its file.
            title: entry
                .track
                .path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned()),
            artists: Vec::new(),
            album: None,
            length: transport.duration,
            url: Some(file_url(&entry.track.path)),
            art_url: None,
        });
    let has_entries = !state.queue.entries.is_empty();
    NowPlaying {
        status: match transport.state {
            // A track on its way is shown as playing, so that the panel
            // does not flicker between tracks.
            PlayState::Playing | PlayState::Loading => PlaybackStatus::Playing,
            PlayState::Paused => PlaybackStatus::Paused,
            PlayState::Stopped => PlaybackStatus::Stopped,
        },
        track,
        position: transport.position,
        volume: if state.output.muted {
            0.0
        } else {
            f64::from(state.output.volume)
        },
        // The desktop moves its position on at this rate between the times
        // it is told one.
        rate: f64::from(state.rate.speed()),
        // Without a stretcher the tempo cannot be changed.
        minimum_rate: if state.rate.stretcher.is_some() {
            f64::from(MIN_TEMPO)
        } else {
            1.0
        },
        maximum_rate: if state.rate.stretcher.is_some() {
            f64::from(MAX_TEMPO)
        } else {
            1.0
        },
        shuffle: state.queue.shuffle,
        loop_status: match state.queue.repeat {
            Repeat::Off => LoopStatus::None,
            Repeat::One => LoopStatus::Track,
            Repeat::All => LoopStatus::Playlist,
        },
        can_play: has_entries,
        can_go_next: has_entries,
        can_go_previous: has_entries,
        can_seek: transport.seekable,
    }
}

/// The command for what the desktop asks, in the state given. `None` for
/// what is not about playback, or no longer applies.
pub fn command_for(command: MediaCommand, state: &State) -> Option<Command> {
    Some(match command {
        MediaCommand::Play => Command::Play,
        MediaCommand::Pause => Command::Pause,
        MediaCommand::PlayPause => Command::TogglePlay,
        MediaCommand::Stop => Command::Stop,
        MediaCommand::Next => Command::Next,
        MediaCommand::Previous => Command::Previous,
        MediaCommand::SeekBy(micros) => {
            let offset = Duration::from_micros(micros.unsigned_abs());
            let position = state.transport.position;
            Command::Seek(if micros < 0 {
                position.saturating_sub(offset)
            } else {
                position + offset
            })
        }
        MediaCommand::SetPosition { track, position } => {
            if state.transport.current != Some(EntryId(track)) {
                return None;
            }
            Command::Seek(position)
        }
        MediaCommand::SetVolume(volume) => Command::SetVolume(volume as f32),
        MediaCommand::SetRate(rate) => Command::SetTempo(rate as f32),
        MediaCommand::SetShuffle(shuffle) => Command::SetShuffle(shuffle),
        MediaCommand::SetLoop(status) => Command::SetRepeat(match status {
            LoopStatus::None => Repeat::Off,
            LoopStatus::Track => Repeat::One,
            LoopStatus::Playlist => Repeat::All,
        }),
        MediaCommand::OpenUri(url) => Command::Add {
            sources: vec![path_of_url(&url)?],
            place: Place::End,
            play: true,
        },
        MediaCommand::Raise | MediaCommand::Quit => return None,
    })
}

/// Keeps the operating system's media integration in step with the state,
/// and passes what it asks for on as commands. Runs until the control
/// thread ends.
pub struct MediaBridge {
    _thread: JoinHandle<()>,
}

impl MediaBridge {
    /// `messages` is the control thread's inbox and `changes` a
    /// subscription to its state. `start` starts the integration, given
    /// where its commands go.
    pub fn start(
        messages: Sender<Message>,
        changes: Receiver<Change>,
        start: impl FnOnce(OnCommand) -> Result<Box<dyn MediaIntegration + Send>, MediaError>,
        on_app: impl Fn(AppRequest) + Send + Sync + 'static,
    ) -> Result<Self, MediaError> {
        let state = Arc::new(Mutex::new(State::default()));
        let seen = Arc::clone(&state);
        // The sender is kept behind a lock so that the callback can be
        // shared between the integration's threads.
        let messages = Mutex::new(messages);
        let mut integration = start(Box::new(move |command| {
            match command {
                MediaCommand::Raise => return on_app(AppRequest::Raise),
                MediaCommand::Quit => return on_app(AppRequest::Quit),
                _ => {}
            }
            let state = seen.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(command) = command_for(command, &state) {
                let _ = messages
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .send(Message::Command(command));
            }
        }))?;
        let thread = thread::Builder::new()
            .name("media".into())
            .spawn(move || {
                let mut shown = NowPlaying::default();
                for change in changes {
                    let now = {
                        let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
                        state.apply(&change);
                        now_playing(&state)
                    };
                    let same_track = now.track.as_ref().map(|track| track.id)
                        == shown.track.as_ref().map(|track| track.id);
                    let jumped =
                        now.position < shown.position || now.position - shown.position > JUMP;
                    integration.update(&now);
                    if same_track && jumped {
                        integration.seeked(now.position);
                    }
                    shown = now;
                }
            })
            .map_err(|error| MediaError::Unavailable(error.to_string()))?;
        Ok(Self { _thread: thread })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Output, Queue, QueueEntry, TrackRef, Transport};

    /// Entry 3 of two entries is playing, 30 seconds into a five minute
    /// track.
    fn state() -> State {
        let entry = |id: u64, path: &str| QueueEntry {
            id: EntryId(id),
            track: TrackRef::file(path),
            unplayable: None,
        };
        State {
            transport: Transport {
                state: PlayState::Playing,
                current: Some(EntryId(3)),
                position: Duration::from_secs(30),
                duration: Some(Duration::from_secs(300)),
                seekable: true,
            },
            queue: Queue {
                entries: vec![
                    entry(2, "/music/a.flac"),
                    entry(3, "/music/Blue in Green.flac"),
                ],
                shuffle: false,
                repeat: Repeat::All,
            },
            output: Output {
                volume: 0.5,
                muted: false,
            },
            ..State::default()
        }
    }

    // nornheim: SOFT-23/AC1
    #[test]
    fn playing_state_is_shown_with_the_current_entry_as_the_track() {
        let now = now_playing(&state());

        assert_eq!(
            now.track,
            Some(TrackDescription {
                id: 3,
                title: Some("Blue in Green".into()),
                artists: Vec::new(),
                album: None,
                length: Some(Duration::from_secs(300)),
                url: Some("file:///music/Blue%20in%20Green.flac".into()),
                art_url: None,
            })
        );
    }

    // nornheim: SOFT-23/AC1
    #[test]
    fn playing_state_is_shown_with_its_status_position_and_volume() {
        let now = now_playing(&state());

        assert_eq!(
            (now.status, now.position, now.volume),
            (PlaybackStatus::Playing, Duration::from_secs(30), 0.5)
        );
    }

    // nornheim: SOFT-23/AC1
    #[test]
    fn muted_output_is_shown_as_volume_zero() {
        let mut state = state();
        state.output.muted = true;

        assert_eq!(now_playing(&state).volume, 0.0);
    }

    /// The state with a stretcher in use and the tempo at a half.
    fn at_half_tempo() -> State {
        let mut state = state();
        state.rate.stretcher = Some("stretch".into());
        state.rate.tempo = 0.5;
        state
    }

    // nornheim: SOFT-66/AC9
    #[test]
    fn tempo_in_effect_is_shown_as_the_rate() {
        assert_eq!(now_playing(&at_half_tempo()).rate, 0.5);
    }

    // nornheim: SOFT-66/AC9
    #[test]
    fn tempo_that_is_not_in_effect_is_shown_as_a_rate_of_one() {
        let mut state = at_half_tempo();
        state.rate.in_effect = false;

        assert_eq!(now_playing(&state).rate, 1.0);
    }

    // nornheim: SOFT-66/AC9
    #[test]
    fn rate_can_be_set_from_a_half_to_double_with_a_stretcher() {
        let now = now_playing(&at_half_tempo());

        assert_eq!((now.minimum_rate, now.maximum_rate), (0.5, 2.0));
    }

    // nornheim: SOFT-66/AC9
    #[test]
    fn rate_can_only_be_one_without_a_stretcher() {
        let now = now_playing(&state());

        assert_eq!((now.minimum_rate, now.maximum_rate), (1.0, 1.0));
    }

    // nornheim: SOFT-66/AC9
    #[test]
    fn rate_asked_for_by_the_desktop_is_the_command_to_set_the_tempo() {
        assert_eq!(
            command_for(MediaCommand::SetRate(1.25), &at_half_tempo()),
            Some(Command::SetTempo(1.25))
        );
    }

    // nornheim: SOFT-23
    #[test]
    fn repeat_all_is_shown_as_looping_the_playlist() {
        assert_eq!(now_playing(&state()).loop_status, LoopStatus::Playlist);
    }

    // nornheim: SOFT-23/AC1
    #[test]
    fn empty_queue_is_shown_as_nothing_to_play() {
        let now = now_playing(&State::default());

        assert_eq!(
            (now.status, now.track, now.can_play),
            (PlaybackStatus::Stopped, None, false)
        );
    }

    // nornheim: SOFT-23/AC1
    #[test]
    fn play_pause_becomes_the_toggle_command() {
        assert_eq!(
            command_for(MediaCommand::PlayPause, &state()),
            Some(Command::TogglePlay)
        );
    }

    // nornheim: SOFT-23/AC1
    #[test]
    fn next_becomes_the_next_command() {
        assert_eq!(
            command_for(MediaCommand::Next, &state()),
            Some(Command::Next)
        );
    }

    // nornheim: SOFT-23/AC1
    #[test]
    fn seek_by_an_offset_becomes_a_seek_to_the_position_plus_the_offset() {
        assert_eq!(
            command_for(MediaCommand::SeekBy(5_000_000), &state()),
            Some(Command::Seek(Duration::from_secs(35)))
        );
    }

    // nornheim: SOFT-23/AC1
    #[test]
    fn seek_back_beyond_the_start_becomes_a_seek_to_the_start() {
        assert_eq!(
            command_for(MediaCommand::SeekBy(-90_000_000), &state()),
            Some(Command::Seek(Duration::ZERO))
        );
    }

    // nornheim: SOFT-23/AC1
    #[test]
    fn set_position_for_the_current_track_becomes_a_seek() {
        let command = MediaCommand::SetPosition {
            track: 3,
            position: Duration::from_secs(120),
        };

        assert_eq!(
            command_for(command, &state()),
            Some(Command::Seek(Duration::from_secs(120)))
        );
    }

    // nornheim: SOFT-23/AC1
    #[test]
    fn set_position_for_a_track_that_is_no_longer_current_becomes_no_command() {
        let command = MediaCommand::SetPosition {
            track: 2,
            position: Duration::from_secs(120),
        };

        assert_eq!(command_for(command, &state()), None);
    }

    // nornheim: SOFT-23
    #[test]
    fn loop_track_becomes_repeat_one() {
        assert_eq!(
            command_for(MediaCommand::SetLoop(LoopStatus::Track), &state()),
            Some(Command::SetRepeat(Repeat::One))
        );
    }

    // nornheim: SOFT-23
    #[test]
    fn open_uri_of_a_file_becomes_adding_and_playing_that_file() {
        let command = MediaCommand::OpenUri("file:///music/My%20Song.flac".into());

        assert_eq!(
            command_for(command, &state()),
            Some(Command::Add {
                sources: vec![PathBuf::from("/music/My Song.flac")],
                place: Place::End,
                play: true,
            })
        );
    }

    // nornheim: SOFT-23
    #[test]
    fn open_uri_that_is_not_a_file_becomes_no_command() {
        let command = MediaCommand::OpenUri("https://example.com/stream".into());

        assert_eq!(command_for(command, &state()), None);
    }

    // nornheim: SOFT-23
    #[test]
    fn file_url_reads_back_as_the_path_it_was_made_from() {
        let path = Path::new("/music/Ærø & co/100% (live).flac");

        assert_eq!(path_of_url(&file_url(path)).as_deref(), Some(path));
    }

    /// An integration that passes what it is told to a test.
    struct Recording(Sender<NowPlaying>);

    impl MediaIntegration for Recording {
        fn update(&mut self, now: &NowPlaying) {
            let _ = self.0.send(now.clone());
        }

        fn seeked(&mut self, _position: Duration) {}
    }

    // nornheim: SOFT-23
    #[test]
    fn bridge_shows_the_integration_the_state_it_is_sent() {
        let (messages, _inbox) = std::sync::mpsc::channel();
        let (changes_in, changes) = std::sync::mpsc::channel();
        let (shown_in, shown) = std::sync::mpsc::channel();
        let _bridge = MediaBridge::start(
            messages,
            changes,
            |_| Ok(Box::new(Recording(shown_in))),
            |_| {},
        )
        .unwrap();

        changes_in
            .send(Change::Everything(Box::new(state())))
            .unwrap();

        assert_eq!(
            shown.recv_timeout(Duration::from_secs(10)),
            Ok(now_playing(&state()))
        );
    }

    // nornheim: SOFT-23
    #[test]
    fn bridge_passes_what_the_integration_asks_for_to_the_control_thread() {
        let (messages, inbox) = std::sync::mpsc::channel();
        let (_changes_in, changes) = std::sync::mpsc::channel();
        let (shown_in, _shown) = std::sync::mpsc::channel();
        let mut ask = None;
        let _bridge = MediaBridge::start(
            messages,
            changes,
            |on_command| {
                ask = Some(on_command);
                Ok(Box::new(Recording(shown_in)))
            },
            |_| {},
        )
        .unwrap();

        ask.unwrap()(MediaCommand::Next);

        assert!(matches!(
            inbox.recv_timeout(Duration::from_secs(10)),
            Ok(Message::Command(Command::Next))
        ));
    }
}
