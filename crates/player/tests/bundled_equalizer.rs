//! The equalizer the player is bundled with, in the whole player: it is
//! there to put in the chain, with its settings and presets, and what is
//! heard through it is what it is set to.
//!
//! These tests need the plugin packages the player's build bundles, which
//! are downloaded and not built here, so they are ignored unless asked for:
//!
//! ```text
//! ci/fetch-plugins.sh
//! cargo test -p softaux-player --test bundled_equalizer -- --ignored
//! ```

mod acceptance;

use std::path::{Path, PathBuf};

use softaux_playback_core::state::{DropoutCause, Notice, ParamValue, PluginKind, SlotStatus};

use acceptance::{CHANNELS, Player, RATE, as_f32, first_difference, flac, unrepeating};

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

/// Writes these samples as a FLAC file and returns its path.
fn flac_file(player: &Player, samples: &[i32]) -> PathBuf {
    let path = player.directory.path().join("audio.flac");
    std::fs::write(&path, flac::file(RATE, CHANNELS, samples, &[], None)).unwrap();
    path
}

/// Three seconds of a 1 kHz tone at a quarter of full scale, in both
/// channels.
fn tone() -> Vec<i32> {
    (0..3 * RATE as usize)
        .flat_map(|frame| {
            let angle = 2.0 * std::f64::consts::PI * 1000.0 * frame as f64 / f64::from(RATE);
            let sample = (8192.0 * angle.sin()).round() as i32;
            [sample; CHANNELS]
        })
        .collect()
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

/// What came of playing the tone through the equalizer with these settings.
struct Run {
    heard: Vec<f32>,
    status: SlotStatus,
    notices: Vec<Notice>,
}

fn tone_through(settings: &[(&str, ParamValue)]) -> Run {
    let mut player = Player::start_with_bundled(&bundled());
    let file = flac_file(&player, &tone());
    let slot = player.add_effect_of(EQUALIZER, settings);
    player.play(vec![file]);
    player.play_to_the_end();
    let status = player
        .state
        .chain
        .iter()
        .find(|entry| entry.id == slot)
        .map(|entry| entry.status.clone())
        .unwrap();
    Run {
        heard: player.heard(),
        status,
        notices: player.notices.clone(),
    }
}

// nornheim: SOFT-60
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn bundled_equalizer_is_listed_as_an_effect_with_a_preamp_and_ten_bands() {
    let player = Player::start_with_bundled(&bundled());

    let equalizer = player.state.plugins.get(EQUALIZER).unwrap();

    let ids: Vec<&str> = equalizer
        .params
        .iter()
        .map(|param| param.id.as_str())
        .collect();
    assert_eq!(
        (equalizer.kind, ids),
        (
            PluginKind::Dsp,
            vec![
                "preamp", "band.31", "band.62", "band.125", "band.250", "band.500", "band.1k",
                "band.2k", "band.4k", "band.8k", "band.16k"
            ]
        )
    );
}

// nornheim: SOFT-60
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn bundled_equalizer_is_listed_with_the_ten_presets_it_ships_with() {
    let player = Player::start_with_bundled(&bundled());

    let names: Vec<&str> = player
        .state
        .plugins
        .get(EQUALIZER)
        .unwrap()
        .presets
        .iter()
        .map(|preset| preset.name.as_str())
        .collect();

    assert_eq!(
        names,
        [
            "Bass boost",
            "Flat",
            "Hip hop",
            "Jazz",
            "Loudness",
            "Metal",
            "Rock",
            "Someone else's headphones",
            "Treble boost",
            "Vocal"
        ]
    );
}

// nornheim: SOFT-60
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn file_played_through_the_equalizer_with_everything_at_0_is_heard_sample_for_sample() {
    let mut player = Player::start_with_bundled(&bundled());
    let samples = unrepeating(3 * u64::from(RATE));
    let file = flac_file(&player, &samples);
    player.add_effect_of(EQUALIZER, &[]);

    player.play(vec![file]);
    player.play_to_the_end();

    assert_eq!(first_difference(&player.heard(), &as_f32(&samples)), None);
}

// nornheim: SOFT-60
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn tone_at_1_khz_is_heard_6_db_louder_with_the_1_khz_band_at_plus_6_db() {
    let run = tone_through(&[("band.1k", ParamValue::Number(6.0))]);

    // The middle second, clear of the start and the end.
    let middle = RATE as usize * CHANNELS..2 * RATE as usize * CHANNELS;
    let gain = level(&run.heard[middle.clone()]) - level(&as_f32(&tone())[middle]);
    assert!((gain - 6.0).abs() < 0.1, "{gain} dB");
}

// nornheim: SOFT-60
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn tone_at_1_khz_is_heard_6_db_quieter_with_the_preamp_at_minus_6_db() {
    let run = tone_through(&[("preamp", ParamValue::Number(-6.0))]);

    let middle = RATE as usize * CHANNELS..2 * RATE as usize * CHANNELS;
    let gain = level(&run.heard[middle.clone()]) - level(&as_f32(&tone())[middle]);
    assert!((gain + 6.0).abs() < 0.1, "{gain} dB");
}

// nornheim: SOFT-60
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn equalizer_is_still_active_when_the_file_has_played() {
    let run = tone_through(&[("band.31", ParamValue::Number(12.0))]);

    assert_eq!(run.status, SlotStatus::Active);
}

// nornheim: SOFT-60
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn no_dropout_is_put_down_to_the_equalizer_while_a_file_plays_through_it() {
    let run = tone_through(&[("band.31", ParamValue::Number(12.0))]);

    let dropouts: Vec<&DropoutCause> = run
        .notices
        .iter()
        .filter_map(|notice| match notice {
            Notice::Dropout(cause) => Some(cause),
            _ => None,
        })
        .collect();
    assert_eq!(dropouts, [&DropoutCause::System; 0]);
}
