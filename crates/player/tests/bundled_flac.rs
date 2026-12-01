//! The FLAC decoder the player is bundled with, in the whole player: a FLAC
//! file is played, shown with its tags and cover, and sought in.
//!
//! These tests need the plugin package the player's build bundles, which is
//! downloaded and not built here, so they are ignored unless asked for:
//!
//! ```text
//! ci/fetch-plugins.sh
//! cargo test -p softaux-player --test bundled_flac -- --ignored
//! ```

mod acceptance;

use std::path::{Path, PathBuf};
use std::time::Duration;

use softaux_library::TrackRef;
use softaux_library::reading::Priority;
use softaux_library::service::LibraryEvent;
use softaux_playback_core::core::Command;

use acceptance::{CHANNELS, Player, RATE, as_f32, first_difference, flac, unrepeating};

const FLAC: &str = "org.softaux.decoder.flac";

/// Where `ci/fetch-plugins.sh` puts the packages the player is bundled with.
fn bundled() -> PathBuf {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bundled-plugins");
    assert!(
        directory.is_dir(),
        "the bundled plugins are missing: run ci/fetch-plugins.sh"
    );
    directory
}

/// A FLAC file of three seconds of audio that never repeats, with tags and
/// a cover of eight by six pixels, and the audio it holds.
fn flac_file(player: &Player) -> (PathBuf, Vec<i32>) {
    let samples = unrepeating(3 * u64::from(RATE));
    let path = player.directory.path().join("blue.flac");
    let bytes = flac::file(
        RATE,
        CHANNELS,
        &samples,
        &["TITLE=Blue", "ARTIST=Someone", "ALBUM=Sky"],
        Some(&flac::png(8, 6)),
    );
    std::fs::write(&path, bytes).unwrap();
    (path, samples)
}

/// Waits for what the Library answers to `asked`, and returns it.
fn answer(player: &mut Player, asked: impl Fn(&LibraryEvent) -> bool) -> LibraryEvent {
    for _ in 0..2000 {
        player.pump();
        if let Some(answer) = player.library_answers.iter().find(|event| asked(event)) {
            return answer.clone();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the Library did not answer in ten seconds");
}

// nornheim: SOFT-48
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn bundled_flac_decoder_is_listed_as_reading_flac_files() {
    let player = Player::start_with_bundled(&bundled());

    let decoder = player.state.plugins.get(FLAC).unwrap();

    assert_eq!(
        (&decoder.extensions[..], &decoder.media_types[..]),
        (
            &["flac".to_owned()][..],
            &["audio/flac".to_owned(), "audio/x-flac".to_owned()][..]
        )
    );
}

// nornheim: SOFT-48
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn flac_file_played_to_its_end_is_heard_sample_for_sample() {
    let mut player = Player::start_with_bundled(&bundled());
    let (file, samples) = flac_file(&player);

    player.play(vec![file]);
    player.play_to_the_end();

    assert_eq!(first_difference(&player.heard(), &as_f32(&samples)), None);
}

// nornheim: SOFT-48
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn flac_file_is_given_its_title_artist_and_album_from_its_comments() {
    let mut player = Player::start_with_bundled(&bundled());
    let (file, _) = flac_file(&player);

    player
        .started
        .library
        .request_metadata(1, TrackRef::file(&file), Priority::Visible);
    let LibraryEvent::Metadata { result, .. } = answer(&mut player, |event| {
        matches!(event, LibraryEvent::Metadata { ticket: 1, .. })
    }) else {
        unreachable!("the answer asked for is metadata");
    };

    let tags = result.unwrap();
    assert_eq!(
        (
            tags.title.as_deref(),
            tags.artist.as_deref(),
            tags.album.as_deref()
        ),
        (Some("Blue"), Some("Someone"), Some("Sky"))
    );
}

// nornheim: SOFT-48
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn flac_file_is_given_its_length_from_the_stream_information() {
    let mut player = Player::start_with_bundled(&bundled());
    let (file, _) = flac_file(&player);

    player
        .started
        .library
        .request_metadata(1, TrackRef::file(&file), Priority::Visible);
    let LibraryEvent::Metadata { result, .. } = answer(&mut player, |event| {
        matches!(event, LibraryEvent::Metadata { ticket: 1, .. })
    }) else {
        unreachable!("the answer asked for is metadata");
    };

    assert_eq!(result.unwrap().duration, Some(Duration::from_secs(3)));
}

// nornheim: SOFT-48
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn flac_file_is_given_the_picture_in_it_as_its_cover() {
    let mut player = Player::start_with_bundled(&bundled());
    let (file, _) = flac_file(&player);

    player
        .started
        .library
        .request_cover_art(1, TrackRef::file(&file), 64, Priority::Visible);
    let LibraryEvent::CoverArt { result, .. } = answer(&mut player, |event| {
        matches!(event, LibraryEvent::CoverArt { ticket: 1, .. })
    }) else {
        unreachable!("the answer asked for is cover art");
    };

    let cover = result.unwrap().expect("the file has a picture");
    assert_eq!((cover.width, cover.height), (8, 6));
}

// nornheim: SOFT-48
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn seek_forward_in_a_flac_file_is_followed_by_the_rest_of_the_file_as_it_is() {
    let mut player = Player::start_with_bundled(&bundled());
    let (file, samples) = flac_file(&player);
    let audio = as_f32(&samples);
    player.play(vec![file]);

    player.command(Command::Seek(Duration::from_secs(2)));
    player.play_to_the_end();

    // What is heard ends with the file's last half second, and is shorter
    // than the file by about what the seek passed over: not the whole file.
    let heard = player.heard();
    let tail = RATE as usize / 2 * CHANNELS;
    let ends_as_the_file =
        heard.len() >= tail && heard[heard.len() - tail..] == audio[audio.len() - tail..];
    let seconds_heard = heard.len() / CHANNELS / RATE as usize;
    assert_eq!((ends_as_the_file, seconds_heard), (true, 1));
}
