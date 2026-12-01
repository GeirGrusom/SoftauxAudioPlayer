//! MPRIS: the D-Bus interface Linux desktops use for media keys and
//! now-playing panels.
//!
//! The player owns the name `org.mpris.MediaPlayer2.<name>` and serves the
//! `org.mpris.MediaPlayer2` and `org.mpris.MediaPlayer2.Player` interfaces
//! at `/org/mpris/MediaPlayer2`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

use super::{
    Identity, LoopStatus, MediaCommand, MediaError, MediaIntegration, NowPlaying, OnCommand,
    PlaybackStatus, TrackDescription,
};

const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
/// The track id MPRIS reserves for "no track".
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";
const TRACK_PREFIX: &str = "/org/softaux/track/";

struct Shared {
    now: Mutex<NowPlaying>,
    identity: Identity,
    on_command: OnCommand,
}

impl Shared {
    fn now(&self) -> NowPlaying {
        self.now
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn micros(duration: Duration) -> i64 {
    i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)
}

fn status_name(status: PlaybackStatus) -> &'static str {
    match status {
        PlaybackStatus::Playing => "Playing",
        PlaybackStatus::Paused => "Paused",
        PlaybackStatus::Stopped => "Stopped",
    }
}

fn loop_name(status: LoopStatus) -> &'static str {
    match status {
        LoopStatus::None => "None",
        LoopStatus::Track => "Track",
        LoopStatus::Playlist => "Playlist",
    }
}

fn track_path(track: Option<&TrackDescription>) -> String {
    track.map_or_else(
        || NO_TRACK.to_owned(),
        |track| format!("{TRACK_PREFIX}{}", track.id),
    )
}

fn owned(value: Value<'_>) -> Option<OwnedValue> {
    value.try_to_owned().ok()
}

/// The track as MPRIS metadata.
fn metadata(track: Option<&TrackDescription>) -> HashMap<String, OwnedValue> {
    let mut entries: Vec<(&str, Option<OwnedValue>)> = vec![(
        "mpris:trackid",
        ObjectPath::try_from(track_path(track))
            .ok()
            .and_then(|path| owned(Value::from(path))),
    )];
    if let Some(track) = track {
        entries.extend([
            (
                "mpris:length",
                track
                    .length
                    .and_then(|length| owned(Value::from(micros(length)))),
            ),
            (
                "xesam:title",
                track
                    .title
                    .clone()
                    .and_then(|title| owned(Value::from(title))),
            ),
            (
                "xesam:album",
                track
                    .album
                    .clone()
                    .and_then(|album| owned(Value::from(album))),
            ),
            (
                "xesam:artist",
                (!track.artists.is_empty())
                    .then(|| owned(Value::from(track.artists.clone())))
                    .flatten(),
            ),
            (
                "xesam:url",
                track.url.clone().and_then(|url| owned(Value::from(url))),
            ),
            (
                "mpris:artUrl",
                track
                    .art_url
                    .clone()
                    .and_then(|url| owned(Value::from(url))),
            ),
        ]);
    }
    entries
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), value?)))
        .collect()
}

struct Root(Arc<Shared>);

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {
        (self.0.on_command)(MediaCommand::Raise);
    }

    fn quit(&self) {
        (self.0.on_command)(MediaCommand::Quit);
    }

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn identity(&self) -> String {
        self.0.identity.title.clone()
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> String {
        self.0.identity.desktop_entry.clone()
    }

    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec!["file".to_owned()]
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        self.0.identity.mime_types.clone()
    }
}

struct Player(Arc<Shared>);

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn next(&self) {
        (self.0.on_command)(MediaCommand::Next);
    }

    fn previous(&self) {
        (self.0.on_command)(MediaCommand::Previous);
    }

    fn pause(&self) {
        (self.0.on_command)(MediaCommand::Pause);
    }

    fn play_pause(&self) {
        (self.0.on_command)(MediaCommand::PlayPause);
    }

    fn stop(&self) {
        (self.0.on_command)(MediaCommand::Stop);
    }

    fn play(&self) {
        (self.0.on_command)(MediaCommand::Play);
    }

    fn seek(&self, offset: i64) {
        (self.0.on_command)(MediaCommand::SeekBy(offset));
    }

    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
        let track = track_id
            .as_str()
            .strip_prefix(TRACK_PREFIX)
            .and_then(|id| id.parse().ok());
        if let (Some(track), Ok(position)) = (track, u64::try_from(position)) {
            (self.0.on_command)(MediaCommand::SetPosition {
                track,
                position: Duration::from_micros(position),
            });
        }
    }

    fn open_uri(&self, uri: String) {
        (self.0.on_command)(MediaCommand::OpenUri(uri));
    }

    #[zbus(property)]
    fn playback_status(&self) -> String {
        status_name(self.0.now().status).to_owned()
    }

    #[zbus(property)]
    fn loop_status(&self) -> String {
        loop_name(self.0.now().loop_status).to_owned()
    }

    #[zbus(property)]
    fn set_loop_status(&mut self, value: String) {
        let status = match value.as_str() {
            "Track" => LoopStatus::Track,
            "Playlist" => LoopStatus::Playlist,
            _ => LoopStatus::None,
        };
        (self.0.on_command)(MediaCommand::SetLoop(status));
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        self.0.now().rate
    }

    /// A rate of 0 is not a rate, by the interface's own account, and one
    /// outside what can be set is left alone, as it says a player may.
    #[zbus(property)]
    fn set_rate(&mut self, value: f64) {
        let now = self.0.now();
        if value != 0.0 && (now.minimum_rate..=now.maximum_rate).contains(&value) {
            (self.0.on_command)(MediaCommand::SetRate(value));
        }
    }

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        self.0.now().shuffle
    }

    #[zbus(property)]
    fn set_shuffle(&mut self, value: bool) {
        (self.0.on_command)(MediaCommand::SetShuffle(value));
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        metadata(self.0.now().track.as_ref())
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.0.now().volume
    }

    #[zbus(property)]
    fn set_volume(&mut self, value: f64) {
        (self.0.on_command)(MediaCommand::SetVolume(value));
    }

    /// Read when asked for. Its changes are not announced; a jump is, with
    /// the `Seeked` signal.
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        micros(self.0.now().position)
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        self.0.now().minimum_rate
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        self.0.now().maximum_rate
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.0.now().can_go_next
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.0.now().can_go_previous
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.0.now().can_play
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.0.now().can_play
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.0.now().can_seek
    }

    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}

/// The player's MPRIS service.
pub struct Mpris {
    connection: Connection,
    shared: Arc<Shared>,
}

impl Mpris {
    /// Serves on the session bus of the desktop.
    pub fn on_session_bus(identity: Identity, on_command: OnCommand) -> Result<Self, MediaError> {
        Self::serve(Builder::session(), identity, on_command)
    }

    /// Serves on the bus at `address`.
    pub fn on_bus(
        address: &str,
        identity: Identity,
        on_command: OnCommand,
    ) -> Result<Self, MediaError> {
        Self::serve(Builder::address(address), identity, on_command)
    }

    fn serve(
        builder: zbus::Result<Builder<'_>>,
        identity: Identity,
        on_command: OnCommand,
    ) -> Result<Self, MediaError> {
        let name = format!("org.mpris.MediaPlayer2.{}", identity.name);
        let shared = Arc::new(Shared {
            now: Mutex::new(NowPlaying::default()),
            identity,
            on_command,
        });
        let connection = builder
            .and_then(|builder| builder.name(name))
            .and_then(|builder| builder.serve_at(PATH, Root(Arc::clone(&shared))))
            .and_then(|builder| builder.serve_at(PATH, Player(Arc::clone(&shared))))
            .and_then(Builder::build)
            .map_err(|error| MediaError::Unavailable(error.to_string()))?;
        Ok(Self { connection, shared })
    }
}

impl MediaIntegration for Mpris {
    fn update(&mut self, now: &NowPlaying) {
        let before = std::mem::replace(
            &mut *self
                .shared
                .now
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            now.clone(),
        );
        // Only what changed is announced. The position never is.
        let mut changed: HashMap<&str, Value<'_>> = HashMap::new();
        if before.status != now.status {
            changed.insert("PlaybackStatus", status_name(now.status).into());
        }
        if before.track != now.track {
            changed.insert("Metadata", metadata(now.track.as_ref()).into());
        }
        if before.volume != now.volume {
            changed.insert("Volume", now.volume.into());
        }
        if before.rate != now.rate {
            changed.insert("Rate", now.rate.into());
        }
        if before.minimum_rate != now.minimum_rate {
            changed.insert("MinimumRate", now.minimum_rate.into());
        }
        if before.maximum_rate != now.maximum_rate {
            changed.insert("MaximumRate", now.maximum_rate.into());
        }
        if before.shuffle != now.shuffle {
            changed.insert("Shuffle", now.shuffle.into());
        }
        if before.loop_status != now.loop_status {
            changed.insert("LoopStatus", loop_name(now.loop_status).into());
        }
        if before.can_go_next != now.can_go_next {
            changed.insert("CanGoNext", now.can_go_next.into());
        }
        if before.can_go_previous != now.can_go_previous {
            changed.insert("CanGoPrevious", now.can_go_previous.into());
        }
        if before.can_play != now.can_play {
            changed.insert("CanPlay", now.can_play.into());
            changed.insert("CanPause", now.can_play.into());
        }
        if before.can_seek != now.can_seek {
            changed.insert("CanSeek", now.can_seek.into());
        }
        if !changed.is_empty() {
            // A desktop that has gone away is not a reason to stop playing.
            let _ = self.connection.emit_signal(
                None::<&str>,
                PATH,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &(PLAYER, changed, Vec::<&str>::new()),
            );
        }
    }

    fn seeked(&mut self, position: Duration) {
        let _ =
            self.connection
                .emit_signal(None::<&str>, PATH, PLAYER, "Seeked", &(micros(position),));
    }
}
