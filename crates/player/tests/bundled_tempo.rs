//! The tempo and pitch plugin the player is bundled with, in the whole
//! player: it is there to add, and a file played through it is heard at
//! the tempo and the pitch that are set.
//!
//! These tests need the plugin packages the player's build bundles, which
//! are downloaded and not built here, so they are ignored unless asked for:
//!
//! ```text
//! ci/fetch-plugins.sh
//! cargo test -p softaux-player --test bundled_tempo -- --ignored
//! ```

mod acceptance;

use std::path::{Path, PathBuf};
use std::time::Duration;

use softaux_playback_core::core::Command;
use softaux_playback_core::state::PluginKind;

use acceptance::{CHANNELS, Player, RATE, as_f32, first_difference, flac, unrepeating};

const TEMPO: &str = "org.softaux.stretcher.tempo";

/// Frames in a stretch of audio that is looked at as one.
const WINDOW: usize = 2048;

/// Where `ci/fetch-plugins.sh` puts the packages the player is bundled with.
fn bundled() -> PathBuf {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bundled-plugins");
    assert!(
        directory.is_dir(),
        "the bundled plugins are missing: run ci/fetch-plugins.sh"
    );
    directory
}

/// A player with the bundled plugins, and the tempo and pitch plugin added.
fn player() -> Player {
    let mut player = Player::start_with_bundled(&bundled());
    player.command(Command::ChooseStretcher(Some(TEMPO.to_owned())));
    player.wait("the tempo and pitch plugin to be in use", |state| {
        state.rate.stretcher.is_some()
    });
    player
}

/// Sets the tempo and the pitch and gives them the time it takes to reach
/// the engine.
fn set_rate(player: &mut Player, tempo: f32, semitones: i32) {
    player.command(Command::SetTempo(tempo));
    player.command(Command::SetPitch(semitones));
    player.run_for(Duration::from_millis(500));
}

/// Writes these samples as a FLAC file of this name and returns its path.
fn flac_file(player: &Player, name: &str, samples: &[i32]) -> PathBuf {
    let path = player.directory.path().join(name);
    std::fs::write(&path, flac::file(RATE, CHANNELS, samples, &[], None)).unwrap();
    path
}

/// A tone at a quarter of full scale, in both channels.
fn tone(frequency: f64, seconds: f64) -> Vec<i32> {
    (0..(seconds * f64::from(RATE)) as usize)
        .flat_map(|frame| {
            let angle = 2.0 * std::f64::consts::PI * frequency * frame as f64 / f64::from(RATE);
            let sample = (8192.0 * angle.sin()).round() as i32;
            [sample; CHANNELS]
        })
        .collect()
}

/// The first channel of interleaved audio.
fn left(interleaved: &[f32]) -> Vec<f32> {
    interleaved.iter().step_by(CHANNELS).copied().collect()
}

/// The middle half of a signal: away from where it starts and stops.
fn middle(samples: &[f32]) -> &[f32] {
    &samples[samples.len() / 4..samples.len() * 3 / 4]
}

/// The frequency of a tone, from how often it crosses zero going up.
fn frequency_of(samples: &[f32]) -> f64 {
    let crossings: Vec<f64> = samples
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| pair[0] < 0.0 && pair[1] >= 0.0)
        // Where between the two samples the crossing is.
        .map(|(index, pair)| index as f64 + f64::from(-pair[0] / (pair[1] - pair[0])))
        .collect();
    let periods = (crossings.len() - 1) as f64;
    periods * f64::from(RATE) / (crossings[crossings.len() - 1] - crossings[0])
}

/// The level of a signal: the root of its mean square, in decibels.
fn level(samples: &[f32]) -> f64 {
    let mean = samples
        .iter()
        .map(|sample| f64::from(*sample).powi(2))
        .sum::<f64>()
        / samples.len() as f64;
    10.0 * mean.log10()
}

fn assert_within(what: &str, value: f64, expected: f64, tolerance: f64) {
    assert!(
        (value - expected).abs() <= tolerance,
        "{what} is {value}; {expected} was expected, to within {tolerance}"
    );
}

/// What is heard of these files, one channel of it, played one after the
/// other at this tempo and pitch.
fn heard_at(tempo: f32, semitones: i32, files: &[Vec<i32>]) -> Vec<f32> {
    let mut player = player();
    set_rate(&mut player, tempo, semitones);
    let paths = files
        .iter()
        .enumerate()
        .map(|(number, samples)| flac_file(&player, &format!("{number}.flac"), samples))
        .collect();
    player.play(paths);
    player.play_to_the_end();
    left(&player.heard())
}

// nornheim: SOFT-70/AC2
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn bundled_tempo_plugin_is_listed_as_a_stretcher_named_tempo_and_pitch() {
    let player = Player::start_with_bundled(&bundled());

    let plugin = player.state.plugins.get(TEMPO).unwrap();

    assert_eq!(
        (plugin.kind, plugin.name.as_str()),
        (PluginKind::Stretcher, "Tempo and pitch")
    );
}

// nornheim: SOFT-70/AC3
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn tone_played_at_double_tempo_is_heard_for_half_its_length() {
    let heard = heard_at(2.0, 0, &[tone(1000.0, 4.0)]);

    // Four seconds in two.
    assert_within("the length", heard.len() as f64, 96_000.0, 512.0);
}

// nornheim: SOFT-70/AC3
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn tone_played_at_double_tempo_is_heard_at_its_own_frequency() {
    let heard = heard_at(2.0, 0, &[tone(1000.0, 4.0)]);

    assert_within("the frequency", frequency_of(middle(&heard)), 1000.0, 2.0);
}

// nornheim: SOFT-70/AC4
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn tone_played_twelve_semitones_up_is_heard_for_its_whole_length() {
    let heard = heard_at(1.0, 12, &[tone(1000.0, 3.0)]);

    assert_within("the length", heard.len() as f64, 144_000.0, 512.0);
}

// nornheim: SOFT-70/AC4
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn tone_played_twelve_semitones_up_is_heard_an_octave_higher() {
    let heard = heard_at(1.0, 12, &[tone(1000.0, 3.0)]);

    assert_within("the frequency", frequency_of(middle(&heard)), 2000.0, 4.0);
}

// nornheim: SOFT-70/AC5
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn file_played_with_tempo_and_pitch_unchanged_is_heard_sample_for_sample() {
    let mut player = player();
    let samples = unrepeating(u64::from(RATE));
    let file = flac_file(&player, "audio.flac", &samples);

    player.play(vec![file]);
    player.play_to_the_end();

    assert_eq!(
        first_difference(&player.heard(), acceptance::trimmed(&as_f32(&samples))),
        None
    );
}

/// How many frames of a signal are of a tone above 700 Hz, counted in
/// windows.
fn frames_of_the_high_tone(samples: &[f32]) -> usize {
    samples
        .as_chunks::<WINDOW>()
        .0
        .iter()
        .filter(|window| {
            let rising = window
                .windows(2)
                .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
                .count();
            rising as f64 * f64::from(RATE) / WINDOW as f64 > 700.0
        })
        .count()
        * WINDOW
}

// nornheim: SOFT-70/AC6
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn seek_to_the_middle_at_half_tempo_plays_the_second_half_of_the_file_for_twice_its_length() {
    let mut player = player();
    set_rate(&mut player, 0.5, 0);
    // Two seconds of a low tone and then two of a high one.
    let mut samples = tone(200.0, 2.0);
    samples.extend(tone(1000.0, 2.0));
    let file = flac_file(&player, "audio.flac", &samples);

    player.play(vec![file]);
    player.command(Command::Seek(Duration::from_secs(2)));
    player.play_to_the_end();

    // The two seconds of the high tone, in four.
    assert_within(
        "the length of the high tone",
        frames_of_the_high_tone(&left(&player.heard())) as f64,
        192_000.0,
        3.0 * WINDOW as f64,
    );
}

// nornheim: SOFT-70/AC7
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn two_files_played_at_a_tempo_are_heard_at_the_tones_level_across_the_join() {
    let heard = heard_at(1.5, 0, &[tone(1000.0, 3.0), tone(1000.0, 3.0)]);

    // The first file ends two seconds in. The quietest stretch of the
    // second around there is as loud as the tone: -15 dB.
    let join = 96_000;
    let quietest = heard[join - 8 * WINDOW..join + 8 * WINDOW]
        .as_chunks::<{ WINDOW / 4 }>()
        .0
        .iter()
        .map(|window| level(window))
        .fold(f64::INFINITY, f64::min);
    assert_within("the quietest level", quietest, -15.05, 1.5);
}

// nornheim: SOFT-70/AC7
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn two_files_played_at_a_tempo_are_heard_for_their_lengths_together_at_that_tempo() {
    let heard = heard_at(1.5, 0, &[tone(1000.0, 3.0), tone(1000.0, 3.0)]);

    // Six seconds in four.
    assert_within("the length", heard.len() as f64, 192_000.0, 512.0);
}
