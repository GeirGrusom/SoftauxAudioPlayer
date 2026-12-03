//! An effect that changes how fast audio plays, in the whole player: what
//! is heard through it is what the effect makes of the file.

mod acceptance;

use softaux_playback_core::state::ParamValue;
use softaux_test_fixtures::Fixture;
use softaux_test_fixtures::model::rate;

use acceptance::{CHANNELS, Player, as_f32, first_difference, trimmed};

/// Three seconds.
const FRAMES: u64 = 144_000;

/// What the rate fixture makes of interleaved stereo at `tempo`.
fn at_tempo(samples: &[f32], tempo: f64) -> Vec<f32> {
    let planar: Vec<f32> = (0..CHANNELS)
        .flat_map(|channel| samples.iter().skip(channel).step_by(CHANNELS).copied())
        .collect();
    let made = rate::whole(&planar, CHANNELS, tempo);
    let count = made.len() / CHANNELS;
    (0..count)
        .flat_map(|frame| (0..CHANNELS).map(move |channel| (channel, frame)))
        .map(|(channel, frame)| made[channel * count + frame])
        .collect()
}

// nornheim: SOFT-74/AC1
#[test]
fn file_played_through_an_effect_at_double_tempo_is_heard_as_the_effect_makes_it() {
    let mut player = Player::start(&[Fixture::PcmDecoder, Fixture::Rate]);
    let (file, samples) = player.file(0, FRAMES);
    player.add_effect(Fixture::Rate, &[("tempo", ParamValue::Number(2.0))]);

    player.play(vec![file]);
    player.play_to_the_end();

    let expected = at_tempo(&as_f32(&samples), 2.0);
    assert_eq!(first_difference(&player.heard(), trimmed(&expected)), None);
}

// nornheim: SOFT-74/AC2
#[test]
fn file_played_through_a_gain_and_then_an_effect_at_half_tempo_is_heard_as_the_two_make_it() {
    let mut player = Player::start(&[Fixture::PcmDecoder, Fixture::Gain, Fixture::Rate]);
    let (file, samples) = player.file(0, FRAMES / 2);
    player.add_effect(Fixture::Gain, &[("gain", ParamValue::Number(0.5))]);
    player.add_effect(Fixture::Rate, &[("tempo", ParamValue::Number(0.5))]);

    player.play(vec![file]);
    player.play_to_the_end();

    let quieter = acceptance::through_gain(&as_f32(&samples), 0.5);
    assert_eq!(
        first_difference(&player.heard(), trimmed(&at_tempo(&quieter, 0.5))),
        None
    );
}
