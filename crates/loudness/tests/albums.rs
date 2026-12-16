//! An album's loudness from the counts kept of its tracks.

mod support;

use softaux_loudness::{Counts, album};
use support::{RATE, measured, tone, wandering};

/// The loudness of two mono tracks as an album, from their counts, and
/// the loudness of the two measured as one piece of audio.
fn album_and_whole(first: &[f32], second: &[f32]) -> (f64, f64) {
    let (one, other) = (measured(RATE, 1, first), measured(RATE, 1, second));
    let together = [first, second].concat();
    (
        album([(&one.counts, one.peak), (&other.counts, other.peak)])
            .loudness
            .unwrap(),
        measured(RATE, 1, &together).loudness.unwrap(),
    )
}

// nornheim: SOFT-105/AC1
#[test]
fn album_loudness_from_two_tracks_counts_is_that_of_the_two_measured_as_one_piece() {
    let (from_counts, as_one) =
        album_and_whole(&wandering(40.0, -12.0, 20.0), &wandering(55.0, -18.0, 14.0));

    assert!(
        (from_counts - as_one).abs() <= 0.1,
        "{from_counts:.3} LUFS from the counts, {as_one:.3} as one piece"
    );
}

// nornheim: SOFT-105/AC2
#[test]
fn album_of_a_loud_track_and_a_quiet_one_has_the_loudness_the_gate_gives_the_two_as_one_piece() {
    // The quiet track is 25 LU below the loud one: the gate leaves all of
    // it out, and the album is as loud as its loud track.
    let (from_counts, as_one) =
        album_and_whole(&tone(RATE, &[(30.0, -10.0)]), &tone(RATE, &[(30.0, -35.0)]));

    assert!(
        (from_counts - as_one).abs() <= 0.1 && (as_one + 10.0).abs() <= 0.1,
        "{from_counts:.3} LUFS from the counts, {as_one:.3} as one piece"
    );
}

// nornheim: SOFT-105/AC1
#[test]
fn counts_of_one_track_give_its_own_loudness_within_a_step() {
    let track = measured(RATE, 1, &wandering(60.0, -9.0, 25.0));

    let from_counts = track.counts.loudness().unwrap();

    assert!(
        (from_counts - track.loudness.unwrap()).abs() <= 0.1,
        "{from_counts:.3} LUFS from the counts, {:.3} measured",
        track.loudness.unwrap()
    );
}

// nornheim: SOFT-105/AC3
#[test]
fn album_peak_is_the_largest_of_its_tracks_peaks() {
    let counts = Counts::default();

    let album = album([(&counts, 0.5), (&counts, 0.92), (&counts, 0.7)]);

    assert_eq!(album.peak, 0.92);
}

// nornheim: SOFT-105
#[test]
fn album_whose_tracks_are_all_silent_has_no_loudness() {
    let silent = measured(RATE, 2, &vec![0.0; RATE as usize * 4]);

    let album = album([(&silent.counts, 0.0), (&silent.counts, 0.0)]);

    assert_eq!(album.loudness, None);
}

// nornheim: SOFT-105/AC4
#[test]
fn counts_packed_and_unpacked_are_the_counts_that_were_packed() {
    let counts = measured(RATE, 1, &wandering(60.0, -9.0, 25.0)).counts;

    assert_eq!(Counts::unpack(&counts.pack()), Ok(counts));
}

// nornheim: SOFT-105/AC4
#[test]
fn counts_of_silence_pack_to_nothing_and_unpack_to_no_blocks() {
    let counts = measured(RATE, 2, &vec![0.0; RATE as usize * 4]).counts;

    let packed = counts.pack();

    assert_eq!(
        (packed.len(), Counts::unpack(&packed).unwrap().blocks()),
        (0, 0)
    );
}

// nornheim: SOFT-105/AC5
#[test]
fn packed_counts_of_four_minutes_ranging_over_30_lu_are_under_a_kilobyte() {
    // Stands in for a track of ordinary music: four minutes whose level
    // wanders over 30 LU, which is more than most music does.
    let counts = measured(RATE, 1, &wandering(240.0, -8.0, 30.0)).counts;

    let packed = counts.pack().len();

    assert!(packed < 1024, "the counts pack to {packed} bytes");
}
