//! The DSD decoder the player is bundled with, in the whole player: a DSF
//! file is played and shown with its title and length.
//!
//! These tests need the plugin package the player's build bundles, which is
//! downloaded and not built here, so they are ignored unless asked for:
//!
//! ```text
//! ci/fetch-plugins.sh
//! cargo test -p softaux-player --test bundled_dsd -- --ignored
//! ```
//!
//! How the decoder reads DSF files and makes PCM of them is tested with the
//! plugin, in its own repository. What is tested here is that the player has
//! it.

mod acceptance;

use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::time::Duration;

use softaux_library::TrackRef;
use softaux_library::reading::Priority;
use softaux_library::service::LibraryEvent;

use acceptance::{CHANNELS, Player, RATE};

const DSD: &str = "org.softaux.decoder.dsd";

/// The bits a second of DSD64, which is what the file is.
const DSD64: u32 = 2_822_400;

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

/// One second of a tone as DSD64, eight bits to a byte with the first in
/// time the lowest.
///
/// The bits are made by a sigma-delta modulator of the second order: a bit
/// is the sign of what two sums, one of the other, have gathered of the
/// difference between the tone and the bits so far.
fn modulated(pitch: f64) -> Vec<u8> {
    let (mut first, mut second) = (0.0, 0.0);
    let mut bytes = vec![0_u8; DSD64 as usize / 8];
    for sample in 0..DSD64 {
        let tone = LEVEL * (TAU * pitch * f64::from(sample) / f64::from(DSD64)).sin();
        let bit = second >= 0.0;
        let fed_back = if bit { 1.0 } else { -1.0 };
        first += tone - fed_back;
        second += first - fed_back;
        bytes[sample as usize / 8] |= u8::from(bit) << (sample % 8);
    }
    bytes
}

/// The tones as a DSF file with the title "Blue".
fn dsf_file(player: &Player) -> PathBuf {
    const BLOCK: usize = 4096;
    let channels = PITCHES.map(modulated);
    // The audio is a block of each channel in turn, the last filled out
    // with zeroes.
    let mut audio = Vec::new();
    for block in 0..channels[0].len().div_ceil(BLOCK) {
        for channel in &channels {
            let held = &channel[block * BLOCK..channel.len().min((block + 1) * BLOCK)];
            audio.extend_from_slice(held);
            audio.resize(audio.len() + BLOCK - held.len(), 0);
        }
    }
    let tag = id3_title("Blue");
    let tag_at = 28 + 52 + 12 + audio.len() as u64;

    let mut file = b"DSD ".to_vec();
    file.extend(28_u64.to_le_bytes());
    file.extend((tag_at + tag.len() as u64).to_le_bytes());
    file.extend(tag_at.to_le_bytes());
    file.extend(b"fmt ");
    file.extend(52_u64.to_le_bytes());
    // The format's version, and 0 for DSD as it is.
    file.extend(1_u32.to_le_bytes());
    file.extend(0_u32.to_le_bytes());
    // Stereo, in two channels.
    file.extend(2_u32.to_le_bytes());
    file.extend(2_u32.to_le_bytes());
    file.extend(DSD64.to_le_bytes());
    // 1 for bits with the first in time the lowest.
    file.extend(1_u32.to_le_bytes());
    file.extend(u64::from(DSD64).to_le_bytes());
    file.extend(u32::try_from(BLOCK).unwrap().to_le_bytes());
    file.extend(0_u32.to_le_bytes());
    file.extend(b"data");
    file.extend((audio.len() as u64 + 12).to_le_bytes());
    file.extend(audio);
    file.extend(tag);

    let path = player.directory.path().join("blue.dsf");
    std::fs::write(&path, file).unwrap();
    path
}

/// The audio the file was made from, at the rate the device plays at.
fn tones() -> Vec<f32> {
    (0..RATE)
        .flat_map(|frame| {
            PITCHES.map(|pitch| {
                (LEVEL * (TAU * pitch * f64::from(frame) / f64::from(RATE)).sin()) as f32
            })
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

// nornheim: SOFT-116
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn bundled_dsd_decoder_is_listed_as_reading_dsf_files() {
    let player = Player::start_with_bundled(&bundled());

    let decoder = player.state.plugins.get(DSD).unwrap();

    assert_eq!(
        (&decoder.extensions[..], &decoder.media_types[..]),
        (
            &["dsf".to_owned()][..],
            &["audio/x-dsf".to_owned(), "audio/dsf".to_owned()][..]
        )
    );
}

// nornheim: SOFT-116
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn dsf_file_is_given_its_title_from_its_tag_and_its_length_from_its_sample_count() {
    let mut player = Player::start_with_bundled(&bundled());
    let file = dsf_file(&player);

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

// nornheim: SOFT-116
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn dsf_file_played_to_its_end_is_heard_as_the_second_of_tones_modulated_in_it() {
    let mut player = Player::start_with_bundled(&bundled());
    let file = dsf_file(&player);

    player.play(vec![file]);
    player.play_to_the_end();

    // The decoder makes PCM at 88.2 kHz of the file, and the player makes
    // 48 kHz of that for the device. What is heard is the tones to within a
    // twentieth of full scale (it is furthest off by 0.013: the device's
    // frames fall a third of a frame after the tones' own, and the bits
    // carry noise), and as long as they are to the sample.
    let heard = player.heard();
    let furthest = heard
        .iter()
        .zip(tones())
        .map(|(heard, modulated)| (heard - modulated).abs())
        .fold(0.0, f32::max);
    assert!(
        heard.len() == RATE as usize * CHANNELS && furthest < 0.05,
        "{} frames were heard, at most {furthest} from the tones",
        heard.len() / CHANNELS
    );
}
