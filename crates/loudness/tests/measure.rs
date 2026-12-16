//! The measure against the signals of EBU Tech 3341, which are defined by
//! what they are and so are made here, and against what ITU-R BS.1770 says
//! of channels.

mod support;

use softaux_loudness::Meter;
use support::{RATE, measured, measured_in_pieces, planar, stereo_loudness, tone};

/// Asserts that a loudness is within a tenth of a loudness unit of the one
/// expected, which is what EBU Tech 3341 asks of a meter.
#[track_caller]
fn assert_loudness(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 0.1,
        "measured {actual:.3} LUFS, expected {expected:.1}"
    );
}

// nornheim: SOFT-104/AC1
#[test]
fn sine_of_1_khz_at_minus_23_dbfs_in_both_channels_measures_minus_23_lufs() {
    // EBU Tech 3341, test signal 1.
    assert_loudness(stereo_loudness(RATE, &[(20.0, -23.0)]), -23.0);
}

// nornheim: SOFT-104/AC1
#[test]
fn sine_of_1_khz_at_minus_33_dbfs_in_both_channels_measures_minus_33_lufs() {
    // EBU Tech 3341, test signal 2.
    assert_loudness(stereo_loudness(RATE, &[(20.0, -33.0)]), -33.0);
}

// nornheim: SOFT-104/AC2
#[test]
fn tone_with_stretches_13_lu_quieter_before_and_after_measures_as_the_tone_alone() {
    // EBU Tech 3341, test signal 3: the quiet stretches are more than 10 LU
    // below the rest and are left out by the relative gate.
    let loudness = stereo_loudness(RATE, &[(10.0, -36.0), (60.0, -23.0), (10.0, -36.0)]);

    assert_loudness(loudness, -23.0);
}

// nornheim: SOFT-104/AC2
#[test]
fn tone_with_stretches_below_minus_70_lufs_at_its_ends_measures_as_without_them() {
    // EBU Tech 3341, test signal 4: the stretches at −72 dBFS are left out
    // by the absolute gate, and so do not pull the relative gate down to
    // where the stretches at −36 dBFS would count.
    let loudness = stereo_loudness(
        RATE,
        &[
            (10.0, -72.0),
            (10.0, -36.0),
            (60.0, -23.0),
            (10.0, -36.0),
            (10.0, -72.0),
        ],
    );

    assert_loudness(loudness, -23.0);
}

// nornheim: SOFT-104/AC2
#[test]
fn tone_at_minus_26_then_minus_20_then_minus_26_dbfs_measures_minus_23_lufs() {
    // EBU Tech 3341, test signal 5: nothing is gated, and the loud third
    // weighs as its power does.
    let loudness = stereo_loudness(RATE, &[(20.0, -26.0), (20.1, -20.0), (20.0, -26.0)]);

    assert_loudness(loudness, -23.0);
}

// nornheim: SOFT-104/AC5
#[test]
fn five_channel_tone_measures_minus_23_lufs_with_its_surrounds_weighted() {
    // EBU Tech 3341, test signal 6: −28 dBFS in left and right, −24 in the
    // centre and −30 in the surrounds. Were the surrounds counted once and
    // not 1.41 times, it would measure −23.4.
    let audio = planar(&[
        tone(RATE, &[(20.0, -28.0)]),
        tone(RATE, &[(20.0, -28.0)]),
        tone(RATE, &[(20.0, -24.0)]),
        tone(RATE, &[(20.0, -30.0)]),
        tone(RATE, &[(20.0, -30.0)]),
    ]);

    assert_loudness(measured(RATE, 5, &audio).loudness.unwrap(), -23.0);
}

// nornheim: SOFT-104/AC5
#[test]
fn tone_in_a_surround_channel_measures_1_5_lu_above_the_same_tone_in_a_front_channel() {
    let silent = || vec![0.0; RATE as usize * 20];
    let sounding = || tone(RATE, &[(20.0, -23.0)]);
    let in_channel = |which: usize| {
        let channels: Vec<Vec<f32>> = (0..6)
            .map(|channel| {
                if channel == which {
                    sounding()
                } else {
                    silent()
                }
            })
            .collect();
        measured(RATE, 6, &planar(&channels)).loudness.unwrap()
    };

    // 5.1 is left, right, centre, low frequency and the two surrounds.
    let difference = in_channel(4) - in_channel(0);

    assert!(
        (difference - 1.49).abs() < 0.01,
        "the surround measures {difference:.3} LU above the front"
    );
}

// nornheim: SOFT-104/AC5
#[test]
fn tone_in_the_low_frequency_channel_adds_nothing_to_the_loudness() {
    let front = || tone(RATE, &[(20.0, -23.0)]);
    let silent = || vec![0.0; RATE as usize * 20];
    let audio = planar(&[
        front(),
        front(),
        silent(),
        // Full scale, in the low-frequency channel.
        tone(RATE, &[(20.0, 0.0)]),
        silent(),
        silent(),
    ]);

    assert_loudness(measured(RATE, 6, &audio).loudness.unwrap(), -23.0);
}

// nornheim: SOFT-104/AC3
#[test]
fn sine_measures_the_same_at_22_05_44_1_48_and_96_khz() {
    let measured = [22_050, 44_100, 48_000, 96_000]
        .map(|rate| (stereo_loudness(rate, &[(20.0, -23.0)]) * 10.0).round() / 10.0);

    assert_eq!(measured, [-23.0; 4]);
}

// nornheim: SOFT-104/AC4
#[test]
fn tone_in_one_channel_of_two_measures_3_lu_below_the_same_tone_in_both() {
    let sounding = tone(RATE, &[(20.0, -23.0)]);
    let audio = planar(&[sounding.clone(), vec![0.0; sounding.len()]]);

    assert_loudness(measured(RATE, 2, &audio).loudness.unwrap(), -26.0);
}

// nornheim: SOFT-104/AC4
#[test]
fn mono_track_measures_as_the_same_tone_in_both_of_two_channels() {
    let audio = tone(RATE, &[(20.0, -23.0)]);

    assert_loudness(measured(RATE, 1, &audio).loudness.unwrap(), -23.0);
}

// nornheim: SOFT-104/AC6
#[test]
fn peak_is_the_largest_sample_given() {
    let mut audio = tone(RATE, &[(2.0, -23.0)]);
    audio[31_000] = 0.9;

    assert_eq!(measured(RATE, 1, &audio).peak, 0.9);
}

// nornheim: SOFT-104/AC6
#[test]
fn peak_of_audio_whose_largest_sample_is_below_zero_is_that_sample_without_its_sign() {
    let mut audio = tone(RATE, &[(2.0, -23.0)]);
    audio[31_000] = -0.95;

    assert_eq!(measured(RATE, 1, &audio).peak, 0.95);
}

// nornheim: SOFT-104/AC6
#[test]
fn peak_is_found_in_the_low_frequency_channel_too() {
    let mut channels = vec![vec![0.0; RATE as usize]; 6];
    channels[3][100] = 0.8;

    assert_eq!(measured(RATE, 6, &planar(&channels)).peak, 0.8);
}

// nornheim: SOFT-104/AC7
#[test]
fn audio_that_is_silent_throughout_has_no_loudness() {
    let audio = vec![0.0; RATE as usize * 20];

    assert_eq!(measured(RATE, 2, &audio).loudness, None);
}

// nornheim: SOFT-104/AC7
#[test]
fn audio_shorter_than_one_block_has_no_loudness() {
    // Three tenths of a second, where a block is four.
    let channel = tone(RATE, &[(0.3, -23.0)]);
    let audio = planar(&[channel.clone(), channel]);

    assert_eq!(measured(RATE, 2, &audio).loudness, None);
}

// nornheim: SOFT-104/AC7
#[test]
fn audio_of_exactly_one_block_has_that_blocks_loudness() {
    let channel = tone(RATE, &[(0.4, -23.0)]);
    let audio = planar(&[channel.clone(), channel]);

    // The filters are still settling over so short a stretch, which is
    // what the measure of it is off by.
    let loudness = measured(RATE, 2, &audio).loudness.unwrap();
    assert!(
        (loudness + 23.0).abs() < 0.5,
        "measured {loudness:.3} LUFS, expected about -23"
    );
}

// nornheim: SOFT-104/AC8
#[test]
fn audio_given_a_frame_at_a_time_measures_the_same_as_given_at_once() {
    let left = tone(RATE, &[(1.0, -30.0), (1.5, -18.0)]);
    let right = tone(RATE, &[(1.0, -20.0), (1.5, -40.0)]);
    let audio = planar(&[left, right]);

    assert_eq!(
        measured_in_pieces(RATE, 2, &audio, 1),
        measured(RATE, 2, &audio)
    );
}

// nornheim: SOFT-104/AC8
#[test]
fn audio_given_in_pieces_that_straddle_the_blocks_measures_the_same_as_given_at_once() {
    let left = tone(RATE, &[(1.0, -30.0), (1.5, -18.0)]);
    let right = tone(RATE, &[(1.0, -20.0), (1.5, -40.0)]);
    let audio = planar(&[left, right]);

    // 4099 is a prime: the pieces end at no boundary of a block.
    assert_eq!(
        measured_in_pieces(RATE, 2, &audio, 4099),
        measured(RATE, 2, &audio)
    );
}

// nornheim: SOFT-104
#[test]
fn audio_at_a_rate_that_is_not_a_multiple_of_ten_measures_as_at_any_other() {
    // At 11 025 Hz a tenth of a second is 1102.5 frames.
    assert_loudness(stereo_loudness(11_025, &[(20.0, -23.0)]), -23.0);
}

// nornheim: SOFT-104
#[test]
fn full_scale_sine_of_1_khz_in_one_channel_of_two_measures_minus_3_lufs() {
    // What ITU-R BS.1770 defines the scale by: −3.01 LKFS.
    let sounding = tone(RATE, &[(20.0, 0.0)]);
    let audio = planar(&[sounding.clone(), vec![0.0; sounding.len()]]);

    let loudness = measured(RATE, 2, &audio).loudness.unwrap();

    assert!(
        (loudness + 3.01).abs() < 0.01,
        "measured {loudness:.3} LUFS, expected -3.01"
    );
}

// nornheim: SOFT-104
#[test]
fn samples_left_over_when_the_channels_do_not_divide_the_block_are_not_measured() {
    // Seven samples for two channels: three frames, and one sample over.
    let mut meter = Meter::new(RATE, 2);

    meter.push(&[0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.99]);

    assert_eq!(meter.finish().peak, 0.6);
}
