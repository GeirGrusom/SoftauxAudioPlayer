//! The MP3 decoder the player is bundled with, in the whole player: an MP3
//! file is played and shown with its title and length.
//!
//! These tests need the plugin package the player's build bundles, which is
//! downloaded and not built here, so they are ignored unless asked for:
//!
//! ```text
//! ci/fetch-plugins.sh
//! cargo test -p softaux-player --test bundled_mp3 -- --ignored
//! ```
//!
//! How the decoder reads tags, lengths and audio is tested with the plugin,
//! in its own repository. What is tested here is that the player has it.

mod acceptance;

use std::f32::consts::TAU;
use std::path::{Path, PathBuf};
use std::time::Duration;

use softaux_library::TrackRef;
use softaux_library::reading::Priority;
use softaux_library::service::LibraryEvent;

use acceptance::{CHANNELS, Player, RATE};

const MP3: &str = "org.softaux.decoder.mp3";

/// One second of a tone of 440 Hz, and in the second channel one of 660 Hz,
/// at 0.4 and 48 kHz, encoded by LAME at 128 kbit/s with its information
/// frame. It is `tones-48000-joint-cbr.mp3` of the plugin's tests, where
/// `make.py` is the recipe for it.
const TONES: &[u8] = include_bytes!("files/tones-48000.mp3");

/// Where `ci/fetch-plugins.sh` puts the packages the player is bundled with.
fn bundled() -> PathBuf {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bundled-plugins");
    assert!(
        directory.is_dir(),
        "the bundled plugins are missing: run ci/fetch-plugins.sh"
    );
    directory
}

/// An ID3v2.3 tag holding a title and nothing else.
fn id3_title(title: &str) -> Vec<u8> {
    // A text frame: its name, its size, two flag bytes, then the encoding
    // (0 is Latin-1) and the text.
    let mut frame = b"TIT2".to_vec();
    frame.extend(u32::try_from(title.len() + 1).unwrap().to_be_bytes());
    frame.extend([0, 0, 0]);
    frame.extend(title.bytes());
    // The tag's size is written seven bits to a byte.
    let size = u32::try_from(frame.len()).unwrap();
    let mut tag = b"ID3\x03\x00\x00".to_vec();
    tag.extend((0..4).rev().map(|byte| ((size >> (7 * byte)) & 0x7f) as u8));
    tag.extend(frame);
    tag
}

/// The tones as an MP3 file with the title "Blue".
fn mp3_file(player: &Player) -> PathBuf {
    let path = player.directory.path().join("blue.mp3");
    let mut bytes = id3_title("Blue");
    bytes.extend(TONES);
    std::fs::write(&path, bytes).unwrap();
    path
}

/// The audio the file was encoded from.
fn tones() -> Vec<f32> {
    (0..RATE)
        .flat_map(|frame| {
            [440.0, 660.0].map(|pitch: f32| 0.4 * (TAU * pitch * frame as f32 / RATE as f32).sin())
        })
        .collect()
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

// nornheim: SOFT-103
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn bundled_mp3_decoder_is_listed_as_reading_mp3_files() {
    let player = Player::start_with_bundled(&bundled());

    let decoder = player.state.plugins.get(MP3).unwrap();

    assert_eq!(
        (&decoder.extensions[..], &decoder.media_types[..]),
        (
            &["mp3".to_owned()][..],
            &["audio/mpeg".to_owned(), "audio/mp3".to_owned()][..]
        )
    );
}

// nornheim: SOFT-103
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn mp3_file_is_given_its_title_from_its_tag_and_its_length_from_its_information_frame() {
    let mut player = Player::start_with_bundled(&bundled());
    let file = mp3_file(&player);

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
        (tags.title.as_deref(), tags.duration),
        (Some("Blue"), Some(Duration::from_secs(1)))
    );
}

// nornheim: SOFT-103
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn mp3_file_played_to_its_end_is_heard_as_the_second_of_tones_encoded_in_it() {
    let mut player = Player::start_with_bundled(&bundled());
    let file = mp3_file(&player);

    player.play(vec![file]);
    player.play_to_the_end();

    // The encoding is lossy: what is heard is the tones to within a
    // twentieth of full scale (it is furthest off, by 0.025, where they
    // begin and end), and as long as they are to the sample.
    let heard = player.heard();
    let furthest = heard
        .iter()
        .zip(tones())
        .map(|(heard, encoded)| (heard - encoded).abs())
        .fold(0.0, f32::max);
    assert!(
        heard.len() == RATE as usize * CHANNELS && furthest < 0.05,
        "{} frames were heard, at most {furthest} from the tones",
        heard.len() / CHANNELS
    );
}
