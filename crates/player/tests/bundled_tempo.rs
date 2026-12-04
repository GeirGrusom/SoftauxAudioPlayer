//! The tempo and pitch plugin the player is bundled with, in the whole
//! player: it is an effect to put in the chain like any other, and a file
//! played through it is heard at the tempo and the pitch it is set to,
//! wherever in the chain it is.
//!
//! How the plugin sounds is tested where it is built. These tests are of
//! its place in the player, and are few because each plays a file in the
//! time the file takes.
//!
//! They need the plugin packages the player's build bundles, which are
//! downloaded and not built here, so they are ignored unless asked for:
//!
//! ```text
//! ci/fetch-plugins.sh
//! cargo test -p softaux-player --test bundled_tempo -- --ignored
//! ```

mod acceptance;

use std::path::{Path, PathBuf};

use softaux_playback_core::state::{ParamValue, PluginKind};

use acceptance::{CHANNELS, Player, RATE, flac};

const TEMPO: &str = "org.softaux.dsp.tempo";
const EQUALIZER: &str = "org.softaux.dsp.equalizer";

/// Where `ci/fetch-plugins.sh` puts the packages the player is bundled with.
fn bundled() -> PathBuf {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bundled-plugins");
    assert!(
        directory.is_dir(),
        "the bundled plugins are missing: run ci/fetch-plugins.sh"
    );
    directory
}

/// Two seconds of a 1 kHz tone at a quarter of full scale, in both
/// channels.
fn tone() -> Vec<i32> {
    (0..2 * RATE as usize)
        .flat_map(|frame| {
            let angle = 2.0 * std::f64::consts::PI * 1000.0 * frame as f64 / f64::from(RATE);
            let sample = (8192.0 * angle.sin()).round() as i32;
            [sample; CHANNELS]
        })
        .collect()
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

/// One of the two effects, as it is set in these tests.
#[derive(Clone, Copy)]
enum Effect {
    /// The tempo and pitch plugin at this tempo, with the pitch raised by
    /// this many semitones.
    Tempo(f32, f32),
    /// The equalizer with its 1 kHz band at +6 dB.
    Louder,
}

/// What is heard of the tone, one channel of it, played through these
/// effects in this order.
fn heard_through(effects: &[Effect]) -> Vec<f32> {
    let mut player = Player::start_with_bundled(&bundled());
    let file = player.directory.path().join("audio.flac");
    std::fs::write(&file, flac::file(RATE, CHANNELS, &tone(), &[], None)).unwrap();
    for effect in effects {
        match *effect {
            Effect::Tempo(tempo, semitones) => player.add_effect_of(
                TEMPO,
                &[
                    ("tempo", ParamValue::Number(tempo)),
                    ("pitch", ParamValue::Number(semitones)),
                ],
            ),
            Effect::Louder => {
                player.add_effect_of(EQUALIZER, &[("band.1k", ParamValue::Number(6.0))])
            }
        };
    }
    player.play(vec![file]);
    player.play_to_the_end();
    player.heard().iter().step_by(CHANNELS).copied().collect()
}

/// How many frames of a signal the tone is heard for, counted in
/// hundredths of a second: those louder than -40 dB. What comes after the
/// tone, the equalizer's tail among it, is quieter.
fn frames_of_the_tone(samples: &[f32]) -> f64 {
    const STRETCH: usize = 480;
    let loud = samples
        .as_chunks::<STRETCH>()
        .0
        .iter()
        .filter(|stretch| level(*stretch) > -40.0)
        .count();
    (loud * STRETCH) as f64
}

/// A window of the plugin, in frames: what a length is right to within.
const WINDOW: f64 = 2048.0;

// nornheim: SOFT-77/AC4
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn bundled_tempo_plugin_is_listed_as_an_effect_with_a_tempo_and_a_pitch() {
    let player = Player::start_with_bundled(&bundled());

    let plugin = player.state.plugins.get(TEMPO).unwrap();

    let ids: Vec<&str> = plugin
        .params
        .iter()
        .map(|param| param.id.as_str())
        .collect();
    assert_eq!(
        (plugin.kind, plugin.name.as_str(), ids),
        (PluginKind::Dsp, "Tempo and pitch", vec!["tempo", "pitch"])
    );
}

// nornheim: SOFT-77/AC4
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn tone_played_at_double_tempo_is_heard_for_half_its_length() {
    let heard = heard_through(&[Effect::Tempo(2.0, 0.0)]);

    // Two seconds in one.
    assert_within("the length", frames_of_the_tone(&heard), 48_000.0, WINDOW);
}

// nornheim: SOFT-77/AC4
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn tone_played_at_half_tempo_is_heard_at_its_own_frequency() {
    let heard = heard_through(&[Effect::Tempo(0.5, 0.0)]);

    assert_within("the frequency", frequency_of(middle(&heard)), 1000.0, 2.0);
}

// nornheim: SOFT-77/AC4
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn tone_played_twelve_semitones_up_is_heard_an_octave_higher() {
    let heard = heard_through(&[Effect::Tempo(1.0, 12.0)]);

    assert_within("the frequency", frequency_of(middle(&heard)), 2000.0, 4.0);
}

// nornheim: SOFT-77/AC5
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn tone_through_the_equalizer_and_then_double_tempo_is_heard_for_half_its_length() {
    let heard = heard_through(&[Effect::Louder, Effect::Tempo(2.0, 0.0)]);

    assert_within("the length", frames_of_the_tone(&heard), 48_000.0, WINDOW);
}

// nornheim: SOFT-77/AC5
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn tone_through_double_tempo_and_then_the_equalizer_is_heard_for_half_its_length() {
    let heard = heard_through(&[Effect::Tempo(2.0, 0.0), Effect::Louder]);

    assert_within("the length", frames_of_the_tone(&heard), 48_000.0, WINDOW);
}

// nornheim: SOFT-77/AC5
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn tone_through_double_tempo_and_then_the_equalizer_is_heard_6_db_louder() {
    let heard = heard_through(&[Effect::Tempo(2.0, 0.0), Effect::Louder]);

    // A quarter of full scale is -15.05 dB.
    assert_within("the level", level(middle(&heard)), -9.05, 0.5);
}
