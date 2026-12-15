//! Misbehaving plugins in the whole player: each ends out of the way for
//! the reason that fits, and every dropout is put down to the plugin that
//! caused it.

mod acceptance;

use std::sync::OnceLock;

use softaux_playback_core::state::{DropoutCause, Notice, ParamValue, SlotId, SlotStatus};
use softaux_test_fixtures::Fixture;
use softaux_test_fixtures::model::{faulty_decoder, faulty_dsp};

use acceptance::Player;

// A misbehaving effect

/// What came of playing three seconds through the faulty effect.
struct EffectRun {
    slot: SlotId,
    status: SlotStatus,
    notices: Vec<Notice>,
}

/// How much the slow effect does for each frame: enough to take longer
/// than the frame lasts, and not so much that one call passes its limit.
const EFFECT_WORK: i32 = 30_000;

const EFFECT_MODES: [faulty_dsp::Mode; 6] = [
    faulty_dsp::Mode::Trap,
    faulty_dsp::Mode::Hang,
    faulty_dsp::Mode::GrowMemory,
    faulty_dsp::Mode::NonFinite,
    faulty_dsp::Mode::WrongLength,
    faulty_dsp::Mode::Slow,
];

/// The run with the effect misbehaving in this way. Each is made once.
fn effect_run(mode: faulty_dsp::Mode) -> &'static EffectRun {
    static RUNS: [OnceLock<EffectRun>; 7] = [const { OnceLock::new() }; 7];
    RUNS[mode.choice() as usize].get_or_init(|| {
        let mut player = Player::start(&[Fixture::PcmDecoder, Fixture::FaultyDsp]);
        let (file, _) = player.file(0, 144_000);
        let slot = player.add_effect(
            Fixture::FaultyDsp,
            &[
                ("mode", ParamValue::Choice(mode.choice())),
                ("work", ParamValue::Integer(EFFECT_WORK)),
            ],
        );
        player.play(vec![file]);
        player.play_to_the_end();
        EffectRun {
            slot,
            status: player.state.chain[0].status.clone(),
            notices: player.notices.clone(),
        }
    })
}

/// Why the effect was switched off, as far as the first line of it.
fn switched_off_because(run: &EffectRun) -> String {
    match &run.status {
        SlotStatus::SwitchedOff(reason) => reason.lines().next().unwrap_or_default().to_owned(),
        other => format!("not switched off: {other:?}"),
    }
}

fn dropouts(notices: &[Notice]) -> Vec<DropoutCause> {
    notices
        .iter()
        .filter_map(|notice| match notice {
            Notice::Dropout(cause) => Some(cause.clone()),
            _ => None,
        })
        .collect()
}

// nornheim: SOFT-37/AC8
#[test]
fn effect_that_traps_ends_switched_off_as_having_crashed() {
    let run = effect_run(faulty_dsp::Mode::Trap);

    assert_eq!(
        switched_off_because(run),
        "the plugin crashed: error while executing at wasm backtrace:"
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn effect_that_hangs_ends_switched_off_for_running_past_its_time_limit() {
    let run = effect_run(faulty_dsp::Mode::Hang);

    assert_eq!(
        switched_off_because(run),
        "a call ran past its time limit of 100 ms"
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn effect_that_grows_its_memory_ends_switched_off_for_asking_for_memory_while_processing() {
    let run = effect_run(faulty_dsp::Mode::GrowMemory);

    assert_eq!(
        switched_off_because(run),
        "the plugin asked for more memory while processing audio"
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn effect_that_returns_samples_that_are_not_numbers_ends_switched_off_for_that() {
    let run = effect_run(faulty_dsp::Mode::NonFinite);

    assert_eq!(
        switched_off_because(run),
        "it kept returning samples that are not numbers, 2048 of them in the last block"
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn effect_that_returns_blocks_a_sample_short_ends_switched_off_for_returning_part_frames() {
    // One sample short of a block of two channels.
    let run = effect_run(faulty_dsp::Mode::WrongLength);

    assert_eq!(
        switched_off_because(run),
        "it kept returning blocks that are not whole frames, the last of 2047 samples"
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn effect_slower_than_real_time_ends_switched_off_as_slower_than_real_time() {
    let run = effect_run(faulty_dsp::Mode::Slow);

    let reason = switched_off_because(run);
    assert_eq!(
        reason.split(':').next(),
        Some("it is slower than real time"),
        "the whole reason: {reason}"
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn effect_slower_than_real_time_makes_the_output_run_dry() {
    let run = effect_run(faulty_dsp::Mode::Slow);

    assert!(
        !dropouts(&run.notices).is_empty(),
        "what the listener was told: {:?}",
        run.notices
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn every_dropout_with_a_misbehaving_effect_is_put_down_to_its_slot() {
    let elsewhere: Vec<(faulty_dsp::Mode, DropoutCause)> = EFFECT_MODES
        .into_iter()
        .flat_map(|mode| {
            let run = effect_run(mode);
            dropouts(&run.notices)
                .into_iter()
                .filter(|cause| *cause != DropoutCause::Slot(run.slot))
                .map(move |cause| (mode, cause))
        })
        .collect();

    assert_eq!(elsewhere, []);
}

// nornheim: SOFT-37
#[test]
fn effect_that_is_switched_off_is_announced_naming_its_plugin() {
    let run = effect_run(faulty_dsp::Mode::Hang);

    let announced: Vec<(SlotId, &str)> = run
        .notices
        .iter()
        .filter_map(|notice| match notice {
            Notice::PluginSwitchedOff { slot, plugin, .. } => Some((*slot, plugin.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(announced, [(run.slot, Fixture::FaultyDsp.id())]);
}

// A misbehaving decoder

/// What came of playing a file of the faulty decoder's, and a good file
/// after it.
struct DecoderRun {
    /// Why each of the two entries could not be played, if it could not.
    unplayable: Vec<Option<String>>,
    notices: Vec<Notice>,
}

/// How much the slow decoder does for each frame: enough to take longer
/// than the frame lasts.
const DECODER_WORK: i32 = 40_000;

const DECODER_MODES: [faulty_decoder::Mode; 7] = [
    faulty_decoder::Mode::OpenFails,
    faulty_decoder::Mode::ErrorMidTrack,
    faulty_decoder::Mode::TrapMidTrack,
    faulty_decoder::Mode::MalformedBlock,
    faulty_decoder::Mode::Hang,
    faulty_decoder::Mode::Slow,
    faulty_decoder::Mode::TooManyFrames,
];

fn decoder_run(mode: faulty_decoder::Mode) -> &'static DecoderRun {
    static RUNS: [OnceLock<DecoderRun>; 9] = [const { OnceLock::new() }; 9];
    RUNS[mode.choice() as usize].get_or_init(|| {
        let mut player = Player::start(&[Fixture::PcmDecoder, Fixture::FaultyDecoder]);
        let faulty = player
            .directory
            .path()
            .join(format!("faulty.{}", faulty_decoder::EXTENSION));
        std::fs::write(&faulty, b"").unwrap();
        let (good, _) = player.file(1, 48_000);
        for (param, value) in [
            ("mode", ParamValue::Choice(mode.choice())),
            ("work", ParamValue::Integer(DECODER_WORK)),
            // A quarter of a second is heard before a fault mid-track.
            ("good-frames", ParamValue::Integer(12_000)),
        ] {
            player.set_decoder_param(Fixture::FaultyDecoder, param, value);
        }
        player.play(vec![faulty, good]);
        player.play_to_the_end();
        DecoderRun {
            unplayable: player
                .state
                .queue
                .entries
                .iter()
                .map(|entry| entry.unplayable.clone())
                .collect(),
            notices: player.notices.clone(),
        }
    })
}

/// Why the faulty decoder's file could not be played, as far as the first
/// line of it.
fn unplayable_because(run: &DecoderRun) -> String {
    match run.unplayable.first() {
        Some(Some(reason)) => reason.lines().next().unwrap_or_default().to_owned(),
        other => format!("not marked: {other:?}"),
    }
}

// nornheim: SOFT-37/AC8
#[test]
fn file_whose_decoder_fails_to_open_it_is_marked_with_what_the_decoder_reported() {
    let run = decoder_run(faulty_decoder::Mode::OpenFails);

    assert_eq!(
        unplayable_because(run),
        "the decoder could not open the file: the decoder reported: PluginError::BadData(\"fixture: open fails\")"
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn file_whose_decoder_reports_an_error_mid_track_is_marked_with_that_error() {
    let run = decoder_run(faulty_decoder::Mode::ErrorMidTrack);

    assert_eq!(
        unplayable_because(run),
        "decoding stopped: the decoder reported: PluginError::BadData(\"fixture: error mid-track\")"
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn file_whose_decoder_traps_mid_track_is_marked_as_its_plugin_having_crashed() {
    let run = decoder_run(faulty_decoder::Mode::TrapMidTrack);

    assert_eq!(
        unplayable_because(run),
        "decoding stopped: the plugin crashed: error while executing at wasm backtrace:"
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn file_whose_decoder_returns_a_block_that_is_not_whole_frames_is_marked_with_the_blocks_size() {
    let run = decoder_run(faulty_decoder::Mode::MalformedBlock);

    // The decoder's 12 000 good frames end 288 short of a block of 4096,
    // and it is asked for those: the block that follows is one sample more.
    assert_eq!(
        unplayable_because(run),
        "decoding stopped: the decoder returned 577 samples for 2 channels when asked for at most 288 frames"
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn file_whose_decoder_returns_more_frames_than_asked_for_is_marked_with_the_blocks_size() {
    let run = decoder_run(faulty_decoder::Mode::TooManyFrames);

    // The decoder's 12 000 good frames end 288 short of a block of 4096,
    // and it is asked for those: the block that follows is one frame more.
    assert_eq!(
        unplayable_because(run),
        "decoding stopped: the decoder returned 578 samples for 2 channels when asked for at most 288 frames"
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn file_whose_decoder_hangs_is_marked_as_a_call_having_run_past_its_time_limit() {
    let run = decoder_run(faulty_decoder::Mode::Hang);

    assert_eq!(
        unplayable_because(run),
        "decoding stopped: a call ran past its time limit of 2000 ms"
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn decoder_slower_than_real_time_makes_the_output_run_dry() {
    let run = decoder_run(faulty_decoder::Mode::Slow);

    assert!(
        !dropouts(&run.notices).is_empty(),
        "what the listener was told: {:?}",
        run.notices
    );
}

// nornheim: SOFT-37/AC8
#[test]
fn every_dropout_with_a_misbehaving_decoder_is_put_down_to_that_decoder() {
    let faulty = DropoutCause::Decoder(Fixture::FaultyDecoder.id().to_owned());
    let elsewhere: Vec<(faulty_decoder::Mode, DropoutCause)> = DECODER_MODES
        .into_iter()
        .flat_map(|mode| {
            let faulty = faulty.clone();
            dropouts(&decoder_run(mode).notices)
                .into_iter()
                .filter(move |cause| *cause != faulty)
                .map(move |cause| (mode, cause))
        })
        .collect();

    assert_eq!(elsewhere, []);
}

// nornheim: SOFT-20/AC6
#[test]
fn good_file_after_the_faulty_decoders_is_played_whatever_went_wrong_before_it() {
    let after: Vec<(faulty_decoder::Mode, Option<String>)> = DECODER_MODES
        .into_iter()
        .map(|mode| (mode, decoder_run(mode).unplayable[1].clone()))
        .filter(|(_, unplayable)| unplayable.is_some())
        .collect();

    assert_eq!(after, []);
}
