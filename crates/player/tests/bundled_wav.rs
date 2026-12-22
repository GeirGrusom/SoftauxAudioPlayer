//! The WAV decoder the player is bundled with, in the whole player: a WAV
//! file is played and shown with its title and length.
//!
//! These tests need the plugin package the player's build bundles, which is
//! downloaded and not built here, so they are ignored unless asked for:
//!
//! ```text
//! ci/fetch-plugins.sh
//! cargo test -p softaux-player --test bundled_wav -- --ignored
//! ```
//!
//! How the decoder reads the forms of WAV file there are is tested with the
//! plugin, in its own repository. What is tested here is that the player has
//! it.

mod acceptance;

use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::time::Duration;

use softaux_library::TrackRef;
use softaux_library::reading::Priority;
use softaux_library::service::LibraryEvent;
use softaux_playback_core::state::Origin;

use acceptance::{CHANNELS, Player, RATE, trimmed};

const WAV: &str = "org.softaux.decoder.wav";

/// The pitch of the tone in each channel, and its level.
const PITCHES: [f64; CHANNELS] = [440.0, 660.0];
const LEVEL: f64 = 0.4;

/// Where `ci/fetch-plugins.sh` puts the packages the player is bundled with.
fn bundled() -> PathBuf {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bundled-plugins");
    assert!(
        directory.is_dir(),
        "the bundled plugins are missing: run ci/fetch-plugins.sh"
    );
    directory
}

/// One second of the tones as 16-bit samples, a frame after another.
fn samples() -> Vec<i16> {
    (0..RATE)
        .flat_map(|frame| {
            PITCHES.map(|pitch| {
                (LEVEL * 32_767.0 * (TAU * pitch * f64::from(frame) / f64::from(RATE)).sin()) as i16
            })
        })
        .collect()
}

/// A chunk of a RIFF file: its name, its length, and its body.
fn chunk(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut chunk = name.to_vec();
    chunk.extend(u32::try_from(body.len()).unwrap().to_le_bytes());
    chunk.extend(body);
    chunk
}

/// The tones as a 16-bit WAV file with the title "Blue".
fn wav_file(player: &Player) -> PathBuf {
    let sample_bytes = 2_u16;
    let frame_bytes = sample_bytes * CHANNELS as u16;
    // PCM is format 1.
    let mut format = 1_u16.to_le_bytes().to_vec();
    format.extend((CHANNELS as u16).to_le_bytes());
    format.extend(RATE.to_le_bytes());
    format.extend((RATE * u32::from(frame_bytes)).to_le_bytes());
    format.extend(frame_bytes.to_le_bytes());
    format.extend((8 * sample_bytes).to_le_bytes());
    let audio: Vec<u8> = samples().into_iter().flat_map(i16::to_le_bytes).collect();
    // The title is the INAM entry of the INFO list, ended by a zero byte
    // and filled out to an even length.
    let mut list = b"INFO".to_vec();
    list.extend(chunk(b"INAM", b"Blue\0\0"));

    let mut body = b"WAVE".to_vec();
    body.extend(chunk(b"fmt ", &format));
    body.extend(chunk(b"data", &audio));
    body.extend(chunk(b"LIST", &list));

    let path = player.directory.path().join("blue.wav");
    std::fs::write(&path, chunk(b"RIFF", &body)).unwrap();
    path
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

// nornheim: SOFT-139/AC3
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn bundled_wav_decoder_is_listed_as_bundled_with_its_version() {
    let player = Player::start_with_bundled(&bundled());

    let decoder = player.state.plugins.get(WAV).unwrap();

    assert_eq!(
        (decoder.origin, decoder.version.as_str()),
        (Origin::Bundled, "2.0.0")
    );
}

// nornheim: SOFT-139
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn bundled_wav_decoder_is_listed_as_reading_wav_files() {
    let player = Player::start_with_bundled(&bundled());

    let decoder = player.state.plugins.get(WAV).unwrap();

    assert_eq!(
        (&decoder.extensions[..], &decoder.media_types[..]),
        (
            &["wav".to_owned(), "wave".to_owned()][..],
            &[
                "audio/wav".to_owned(),
                "audio/x-wav".to_owned(),
                "audio/vnd.wave".to_owned()
            ][..]
        )
    );
}

// nornheim: SOFT-139
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn wav_file_is_given_its_title_from_its_info_list_and_its_length_from_its_data() {
    let mut player = Player::start_with_bundled(&bundled());
    let file = wav_file(&player);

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

// nornheim: SOFT-139/AC1
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn wav_file_played_to_its_end_is_heard_as_the_samples_in_it() {
    let mut player = Player::start_with_bundled(&bundled());
    let file = wav_file(&player);

    player.play(vec![file]);
    player.play_to_the_end();

    // Nothing is lost: a 16-bit sample is heard as itself over 32,768.
    // What is heard is kept without the silence around it, and the tones
    // begin at zero.
    let stored: Vec<f32> = samples()
        .into_iter()
        .map(|sample| f32::from(sample) / 32_768.0)
        .collect();
    assert_eq!(player.heard(), trimmed(&stored));
}
