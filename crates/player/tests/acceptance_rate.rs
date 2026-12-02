//! Tempo and pitch in the whole player: a stretcher plugin is found, the
//! listener's tempo reaches the engine through it, and what is heard is
//! what the stretcher makes of the file.

mod acceptance;

use std::time::Duration;

use softaux_playback_core::core::Command;
use softaux_playback_core::state::ParamValue;
use softaux_test_fixtures::Fixture;
use softaux_test_fixtures::model::{rate, stretcher};

use acceptance::{CHANNELS, Player, as_f32, first_difference, trimmed};

/// Three seconds.
const FRAMES: u64 = 144_000;

/// What the stretcher fixture makes of interleaved stereo at `tempo`.
fn stretched(samples: &[f32], tempo: f64) -> Vec<f32> {
    let planar: Vec<f32> = (0..CHANNELS)
        .flat_map(|channel| samples.iter().skip(channel).step_by(CHANNELS).copied())
        .collect();
    let made = stretcher::Stretcher::new(CHANNELS)
        .process(&planar, tempo)
        .samples;
    let count = made.len() / CHANNELS;
    (0..count)
        .flat_map(|frame| (0..CHANNELS).map(move |channel| (channel, frame)))
        .map(|(channel, frame)| made[channel * count + frame])
        .collect()
}

/// A player that has found `stretcher`, which the listener has added.
fn player_with(stretcher: Fixture) -> Player {
    let mut player = Player::start(&[Fixture::PcmDecoder, stretcher]);
    player.command(Command::ChooseStretcher(Some(stretcher.id().to_owned())));
    player.wait("the stretcher to be found", |state| {
        state.rate.stretcher.is_some()
    });
    player
}

/// Sets the tempo and gives it the time it takes to reach the engine.
fn set_tempo(player: &mut Player, tempo: f32) {
    player.command(Command::SetTempo(tempo));
    player.run_for(Duration::from_millis(500));
}

// nornheim: SOFT-71/AC2
#[test]
fn stretcher_added_is_the_one_the_player_uses() {
    let player = player_with(Fixture::Stretcher);

    assert_eq!(
        player.state.rate.stretcher.as_deref(),
        Some(Fixture::Stretcher.id())
    );
}

// nornheim: SOFT-66/AC3
#[test]
fn file_played_at_double_tempo_is_heard_as_the_stretcher_gives_it() {
    let mut player = player_with(Fixture::Stretcher);
    let (file, samples) = player.file(0, FRAMES);
    set_tempo(&mut player, 2.0);

    player.play(vec![file]);
    player.play_to_the_end();

    let expected = stretched(&as_f32(&samples), 2.0);
    assert_eq!(first_difference(&player.heard(), trimmed(&expected)), None);
}

// nornheim: SOFT-66/AC1
#[test]
fn file_played_with_a_stretcher_and_the_tempo_unchanged_is_heard_sample_for_sample() {
    let mut player = player_with(Fixture::Stretcher);
    let (file, samples) = player.file(0, FRAMES);

    player.play(vec![file]);
    player.play_to_the_end();

    assert_eq!(
        first_difference(&player.heard(), trimmed(&as_f32(&samples))),
        None
    );
}

// An effect in the chain that changes how fast audio plays.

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
