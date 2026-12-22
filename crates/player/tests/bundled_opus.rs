//! The Opus decoder the player is bundled with, in the whole player: Opus
//! files are played and shown with their titles and lengths.
//!
//! These tests need the plugin package the player's build bundles, which is
//! downloaded and not built here, so they are ignored unless asked for:
//!
//! ```text
//! ci/fetch-plugins.sh
//! cargo test -p softaux-player --test bundled_opus -- --ignored
//! ```
//!
//! How the decoder reads tags, lengths and audio is tested with the plugin,
//! in its own repository. What is tested here is that the player has it.
//!
//! The two files are the halves of one recording: two seconds of a tone of
//! 440.5 Hz, and in the second channel one of 660.5 Hz, at 0.4 and 48 kHz.
//! Each half was encoded by ffmpeg's libopus at 96 kbit/s, with the title
//! "Blue" for the first and "Green" for the second:
//!
//! ```text
//! ffmpeg -f lavfi \
//!   -i "aevalsrc=0.4*sin(2*PI*440.5*t)|0.4*sin(2*PI*660.5*t):s=48000:d=2" \
//!   -af atrim=end_sample=48000 \
//!   -c:a libopus -b:a 96k -bitexact -metadata title=Blue tones-first.opus
//! ```
//!
//! and for the second `-af "atrim=start_sample=48000,asetpts=PTS-STARTPTS"`.

mod acceptance;

use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::time::Duration;

use softaux_library::TrackRef;
use softaux_library::reading::Priority;
use softaux_library::service::LibraryEvent;
use softaux_playback_core::core::Command;
use softaux_playback_core::state::{AudioSettings, ReplayGainMode};

use acceptance::{CHANNELS, Player, RATE};

const OPUS: &str = "org.softaux.decoder.opus";

const FIRST: &[u8] = include_bytes!("files/tones-first.opus");
const SECOND: &[u8] = include_bytes!("files/tones-second.opus");

/// The pitch of the tone in each channel, and its level.
const PITCHES: [f64; CHANNELS] = [440.5, 660.5];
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

/// Writes `bytes` as a file of this name where the player keeps its own.
fn file(player: &Player, name: &str, bytes: &[u8]) -> PathBuf {
    let path = player.directory.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

/// The first `seconds` of the recording the files were encoded from.
fn tones(seconds: u32) -> Vec<f32> {
    (0..seconds * RATE)
        .flat_map(|frame| {
            PITCHES.map(|pitch| {
                (LEVEL * (TAU * pitch * f64::from(frame) / f64::from(RATE)).sin()) as f32
            })
        })
        .collect()
}

/// How far what was heard is from the tones where it is furthest.
fn furthest(heard: &[f32], tones: &[f32]) -> f32 {
    heard
        .iter()
        .zip(tones)
        .map(|(heard, encoded)| (heard - encoded).abs())
        .fold(0.0, f32::max)
}

/// The level of some audio in decibels, as its mean power.
fn level(samples: &[f32]) -> f64 {
    let power: f64 = samples
        .iter()
        .map(|sample| f64::from(*sample).powi(2))
        .sum::<f64>()
        / samples.len() as f64;
    10.0 * power.log10()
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

// nornheim: SOFT-124/AC1
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn bundled_opus_decoder_is_listed_as_reading_opus_files() {
    let player = Player::start_with_bundled(&bundled());

    let decoder = player.state.plugins.get(OPUS).unwrap();

    assert_eq!(
        (&decoder.extensions[..], &decoder.media_types[..]),
        (
            &["opus".to_owned()][..],
            &["audio/opus".to_owned(), "audio/ogg".to_owned()][..]
        )
    );
}

// nornheim: SOFT-124/AC2
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn opus_file_is_given_its_title_from_its_comments_and_its_length_from_its_last_page() {
    let mut player = Player::start_with_bundled(&bundled());
    let file = file(&player, "blue.opus", FIRST);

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

// nornheim: SOFT-124/AC2
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn opus_file_played_to_its_end_is_heard_as_the_second_of_tones_encoded_in_it() {
    let mut player = Player::start_with_bundled(&bundled());
    let file = file(&player, "blue.opus", FIRST);

    player.play(vec![file]);
    player.play_to_the_end();

    // The encoding is lossy: what is heard is the tones to within a
    // twentieth of full scale, and as long as they are to the sample.
    let heard = player.heard();
    let furthest = furthest(&heard, &tones(1));
    assert!(
        heard.len() == RATE as usize * CHANNELS && furthest < 0.05,
        "{} frames were heard, at most {furthest} from the tones",
        heard.len() / CHANNELS
    );
}

// nornheim: SOFT-124/AC3
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn two_opus_files_cut_from_one_recording_are_heard_as_the_recording_unbroken() {
    let mut player = Player::start_with_bundled(&bundled());
    let files = vec![
        file(&player, "blue.opus", FIRST),
        file(&player, "green.opus", SECOND),
    ];

    player.play(files);
    player.play_to_the_end();

    // A gap or a repeat where the files meet would put every frame after
    // it out of step with the tones, which swing through 0.8.
    let heard = player.heard();
    let furthest = furthest(&heard, &tones(2));
    assert!(
        heard.len() == 2 * RATE as usize * CHANNELS && furthest < 0.05,
        "{} frames were heard, at most {furthest} from the tones",
        heard.len() / CHANNELS
    );
}

// nornheim: SOFT-124/AC4
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn opus_file_without_gain_tags_is_heard_at_the_level_chosen_once_it_is_measured() {
    let mut player = Player::start_with_bundled(&bundled());
    let folder = player.directory.path().join("music");
    std::fs::create_dir(&folder).unwrap();
    let file = file(&player, "music/blue.opus", FIRST);
    player.command(Command::SetAudio(AudioSettings {
        replay_gain: ReplayGainMode::Track,
        level_lufs: -20.0,
        ..AudioSettings::default()
    }));
    player.command(Command::AddMusicFolder(folder));
    player.wait("the file to be measured", |state| {
        (state.measuring.measured, state.measuring.of) == (1, 1)
    });

    player.play(vec![file]);
    player.play_to_the_end();

    // Two tones of equal power, one in each channel, are as loud in LUFS
    // as their mean power in decibels and 2.3 more (3.0 for the two
    // channels, less 0.7 that the measure takes off). At -20 LUFS the
    // power heard is -22.3 dB; as encoded it is -11.0 dB. The level is
    // taken of the second half: the adjustment of the first track played
    // is found while it starts, and holds from a moment after.
    let heard = player.heard();
    let heard = level(&heard[heard.len() / 2..]);
    assert!(
        (heard - -22.3).abs() < 0.5,
        "the file was heard at {heard:.2} dB"
    );
}
