//! The MPRIS service, talked to over a D-Bus daemon the test starts for
//! itself, as a desktop's media keys and now-playing panel would.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use softaux_platform::media_integration::mpris::Mpris;
use softaux_platform::media_integration::{
    Identity, LoopStatus, MediaCommand, MediaIntegration, NowPlaying, PlaybackStatus,
    TrackDescription,
};
use tempfile::TempDir;
use zbus::blocking::connection::Builder;
use zbus::blocking::{Connection, Proxy};
use zbus::proxy::CacheProperties;
use zbus::zvariant::{ObjectPath, OwnedValue};

const NAME: &str = "org.mpris.MediaPlayer2.softauxtest";
const PATH: &str = "/org/mpris/MediaPlayer2";

/// A D-Bus daemon of the test's own, the service on it, and a client.
struct Rig {
    daemon: Child,
    _directory: TempDir,
    service: Mpris,
    commands: Receiver<MediaCommand>,
    client: Connection,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn rig() -> Rig {
    let directory = TempDir::new().unwrap();
    let mut daemon = Command::new("dbus-daemon")
        .arg("--session")
        .arg("--nofork")
        .arg("--print-address")
        .arg(format!(
            "--address=unix:path={}",
            directory.path().join("bus").display()
        ))
        .stdout(Stdio::piped())
        .spawn()
        .expect("dbus-daemon is installed");
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let address = address.trim();

    let (sender, commands) = mpsc::channel();
    let service = Mpris::on_bus(
        address,
        Identity {
            name: "softauxtest".into(),
            title: "Softaux Audio Player".into(),
            desktop_entry: "softaux-player".into(),
            mime_types: vec!["audio/flac".into()],
        },
        Box::new(move |command| {
            let _ = sender.send(command);
        }),
    )
    .unwrap();
    let client = Builder::address(address).unwrap().build().unwrap();
    Rig {
        daemon,
        _directory: directory,
        service,
        commands,
        client,
    }
}

fn proxy_on<'a>(
    client: &'a Connection,
    interface: &'static str,
    cache: CacheProperties,
) -> Proxy<'a> {
    zbus::blocking::proxy::Builder::new(client)
        .destination(NAME)
        .unwrap()
        .path(PATH)
        .unwrap()
        .interface(interface)
        .unwrap()
        .cache_properties(cache)
        .build()
        .unwrap()
}

impl Rig {
    fn proxy(&self, interface: &'static str, cache: CacheProperties) -> Proxy<'_> {
        proxy_on(&self.client, interface, cache)
    }

    /// The player interface, reading every property from the service.
    fn player(&self) -> Proxy<'_> {
        self.proxy("org.mpris.MediaPlayer2.Player", CacheProperties::No)
    }

    fn command(&self) -> MediaCommand {
        self.commands
            .recv_timeout(Duration::from_secs(10))
            .expect("a command")
    }
}

fn playing() -> NowPlaying {
    NowPlaying {
        status: PlaybackStatus::Playing,
        track: Some(TrackDescription {
            id: 7,
            title: Some("Blue in Green".into()),
            artists: vec!["Miles Davis".into()],
            album: Some("Kind of Blue".into()),
            length: Some(Duration::from_secs(337)),
            url: Some("file:///music/blue.flac".into()),
            art_url: None,
        }),
        position: Duration::from_millis(12_500),
        volume: 0.5,
        rate: 1.5,
        minimum_rate: 0.5,
        maximum_rate: 2.0,
        shuffle: true,
        loop_status: LoopStatus::Playlist,
        can_play: true,
        can_go_next: true,
        can_go_previous: true,
        can_seek: true,
    }
}

// Commands

// nornheim: SOFT-23/AC1
#[test]
fn play_call_is_delivered_as_the_play_command() {
    let rig = rig();

    rig.player().call_method("Play", &()).unwrap();

    assert_eq!(rig.command(), MediaCommand::Play);
}

// nornheim: SOFT-23/AC1
#[test]
fn pause_call_is_delivered_as_the_pause_command() {
    let rig = rig();

    rig.player().call_method("Pause", &()).unwrap();

    assert_eq!(rig.command(), MediaCommand::Pause);
}

// nornheim: SOFT-23/AC1
#[test]
fn play_pause_call_is_delivered_as_the_play_pause_command() {
    let rig = rig();

    rig.player().call_method("PlayPause", &()).unwrap();

    assert_eq!(rig.command(), MediaCommand::PlayPause);
}

// nornheim: SOFT-23/AC1
#[test]
fn stop_call_is_delivered_as_the_stop_command() {
    let rig = rig();

    rig.player().call_method("Stop", &()).unwrap();

    assert_eq!(rig.command(), MediaCommand::Stop);
}

// nornheim: SOFT-23/AC1
#[test]
fn next_call_is_delivered_as_the_next_command() {
    let rig = rig();

    rig.player().call_method("Next", &()).unwrap();

    assert_eq!(rig.command(), MediaCommand::Next);
}

// nornheim: SOFT-23/AC1
#[test]
fn previous_call_is_delivered_as_the_previous_command() {
    let rig = rig();

    rig.player().call_method("Previous", &()).unwrap();

    assert_eq!(rig.command(), MediaCommand::Previous);
}

// nornheim: SOFT-23/AC1
#[test]
fn seek_call_is_delivered_with_its_offset_in_microseconds() {
    let rig = rig();

    rig.player().call_method("Seek", &(-5_000_000i64,)).unwrap();

    assert_eq!(rig.command(), MediaCommand::SeekBy(-5_000_000));
}

// nornheim: SOFT-23/AC1
#[test]
fn set_position_call_is_delivered_with_the_track_and_the_position() {
    let rig = rig();
    let track = ObjectPath::try_from("/org/softaux/track/7").unwrap();

    rig.player()
        .call_method("SetPosition", &(track, 90_000_000i64))
        .unwrap();

    assert_eq!(
        rig.command(),
        MediaCommand::SetPosition {
            track: 7,
            position: Duration::from_secs(90)
        }
    );
}

// nornheim: SOFT-23/AC1
#[test]
fn volume_property_set_is_delivered_as_the_volume_command() {
    let rig = rig();

    rig.player().set_property("Volume", 0.25f64).unwrap();

    assert_eq!(rig.command(), MediaCommand::SetVolume(0.25));
}

// nornheim: SOFT-66/AC9
#[test]
fn rate_property_set_within_its_range_is_delivered_as_the_rate_command() {
    let mut rig = rig();
    rig.service.update(&playing());

    rig.player().set_property("Rate", 0.75f64).unwrap();

    assert_eq!(rig.command(), MediaCommand::SetRate(0.75));
}

// nornheim: SOFT-66/AC9
#[test]
fn rate_property_set_beyond_its_range_leaves_the_rate_published_as_it_was() {
    let mut rig = rig();
    rig.service.update(&playing());

    rig.player().set_property("Rate", 8.0f64).unwrap();

    assert_eq!(rig.player().get_property::<f64>("Rate").unwrap(), 1.5);
}

// nornheim: SOFT-66/AC9
#[test]
fn rate_is_published_as_set() {
    let mut rig = rig();

    rig.service.update(&playing());

    assert_eq!(rig.player().get_property::<f64>("Rate").unwrap(), 1.5);
}

// nornheim: SOFT-66/AC9
#[test]
fn least_and_greatest_rate_are_published_as_set() {
    let mut rig = rig();

    rig.service.update(&playing());

    assert_eq!(
        (
            rig.player().get_property::<f64>("MinimumRate").unwrap(),
            rig.player().get_property::<f64>("MaximumRate").unwrap()
        ),
        (0.5, 2.0)
    );
}

// nornheim: SOFT-66/AC9
#[test]
fn rate_of_a_player_that_has_said_nothing_yet_is_one() {
    let rig = rig();

    assert_eq!(rig.player().get_property::<f64>("Rate").unwrap(), 1.0);
}

// nornheim: SOFT-23
#[test]
fn open_uri_call_is_delivered_with_the_uri() {
    let rig = rig();

    rig.player()
        .call_method("OpenUri", &("file:///music/a.flac",))
        .unwrap();

    assert_eq!(
        rig.command(),
        MediaCommand::OpenUri("file:///music/a.flac".into())
    );
}

// What is published

// nornheim: SOFT-23/AC1
#[test]
fn playback_status_is_published_by_name() {
    let mut rig = rig();

    rig.service.update(&playing());

    assert_eq!(
        rig.player()
            .get_property::<String>("PlaybackStatus")
            .unwrap(),
        "Playing"
    );
}

// nornheim: SOFT-23/AC1
#[test]
fn position_is_published_in_microseconds() {
    let mut rig = rig();

    rig.service.update(&playing());

    assert_eq!(
        rig.player().get_property::<i64>("Position").unwrap(),
        12_500_000
    );
}

// nornheim: SOFT-23/AC1
#[test]
fn volume_is_published_as_set() {
    let mut rig = rig();

    rig.service.update(&playing());

    assert_eq!(rig.player().get_property::<f64>("Volume").unwrap(), 0.5);
}

// nornheim: SOFT-23
#[test]
fn loop_status_is_published_by_name() {
    let mut rig = rig();

    rig.service.update(&playing());

    assert_eq!(
        rig.player().get_property::<String>("LoopStatus").unwrap(),
        "Playlist"
    );
}

fn published_metadata(rig: &Rig) -> HashMap<String, OwnedValue> {
    rig.player().get_property("Metadata").unwrap()
}

// nornheim: SOFT-23/AC1
#[test]
fn metadata_holds_the_tracks_title() {
    let mut rig = rig();

    rig.service.update(&playing());

    let title: String = published_metadata(&rig)["xesam:title"]
        .try_clone()
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(title, "Blue in Green");
}

// nornheim: SOFT-23/AC1
#[test]
fn metadata_holds_the_tracks_length_in_microseconds() {
    let mut rig = rig();

    rig.service.update(&playing());

    let length: i64 = published_metadata(&rig)["mpris:length"]
        .try_clone()
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(length, 337_000_000);
}

// nornheim: SOFT-23/AC1
#[test]
fn metadata_names_the_track_by_an_object_path_holding_its_id() {
    let mut rig = rig();

    rig.service.update(&playing());

    let track: ObjectPath<'_> = published_metadata(&rig)["mpris:trackid"]
        .try_clone()
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(track.as_str(), "/org/softaux/track/7");
}

// nornheim: SOFT-23/AC1
#[test]
fn metadata_without_a_track_names_the_no_track_path() {
    let rig = rig();

    let track: ObjectPath<'_> = published_metadata(&rig)["mpris:trackid"]
        .try_clone()
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(track.as_str(), "/org/mpris/MediaPlayer2/TrackList/NoTrack");
}

// nornheim: SOFT-23
#[test]
fn identity_is_published_on_the_root_interface() {
    let rig = rig();

    let identity: String = rig
        .proxy("org.mpris.MediaPlayer2", CacheProperties::No)
        .get_property("Identity")
        .unwrap();

    assert_eq!(identity, "Softaux Audio Player");
}

// nornheim: SOFT-23/AC1
#[test]
fn change_of_status_reaches_a_client_that_follows_property_changes() {
    let mut rig = rig();
    // This client reads a property once and from then on goes by the
    // changes the service announces.
    let client = rig.client.clone();
    let follower = proxy_on(
        &client,
        "org.mpris.MediaPlayer2.Player",
        CacheProperties::Yes,
    );
    let _stopped: String = follower.get_property("PlaybackStatus").unwrap();

    rig.service.update(&playing());

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut status = String::new();
    while status != "Playing" && Instant::now() < deadline {
        status = follower.get_property("PlaybackStatus").unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(status, "Playing");
}

// nornheim: SOFT-23/AC1
#[test]
fn seek_is_announced_with_the_new_position_in_microseconds() {
    let mut rig = rig();
    let client = rig.client.clone();
    let player = proxy_on(
        &client,
        "org.mpris.MediaPlayer2.Player",
        CacheProperties::No,
    );
    let mut seeked = player.receive_signal("Seeked").unwrap();

    rig.service.seeked(Duration::from_secs(42));

    let position: (i64,) = seeked.next().unwrap().body().deserialize().unwrap();
    assert_eq!(position, (42_000_000,));
}
