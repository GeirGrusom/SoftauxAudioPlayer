//! ReplayGain: how much louder or quieter a track is played, from the
//! adjustments stored with it and the listener's settings.

use softaux_library::loudness::REFERENCE;
use softaux_library::metadata::ReplayGain;

use crate::state::{AudioSettings, ReplayGainMode};

/// The factor a track's samples are multiplied by.
///
/// In track mode the track's own adjustment is used, in album mode the
/// album's; where the one asked for is not stored, the other stands in. An
/// adjustment brings a track to [`REFERENCE`], and from there it is brought
/// to the level the listener chose. A track with no adjustment stored is
/// played as it is. Where the peak is stored, the factor is held down so
/// that the peak stays within full scale.
pub fn factor(settings: &AudioSettings, stored: &ReplayGain) -> f32 {
    let track = (stored.track_gain, stored.track_peak);
    let album = (stored.album_gain, stored.album_peak);
    let (first, second) = match settings.replay_gain {
        ReplayGainMode::Off => return 1.0,
        ReplayGainMode::Track => (track, album),
        ReplayGainMode::Album => (album, track),
    };
    let (gain, peak) = match (first, second) {
        ((Some(gain), peak), _) | ((None, _), (Some(gain), peak)) => (gain, peak),
        ((None, _), (None, _)) => return 1.0,
    };
    let from_reference = settings.level_lufs - REFERENCE as f32;
    let factor = 10f32.powf((gain + from_reference) / 20.0);
    match peak {
        Some(peak) if peak > 0.0 => factor.min(1.0 / peak),
        _ => factor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(mode: ReplayGainMode, level_lufs: f32) -> AudioSettings {
        AudioSettings {
            replay_gain: mode,
            level_lufs,
            ..AudioSettings::default()
        }
    }

    /// A track 6 dB too loud on its own and 3 dB too loud for its album.
    fn stored() -> ReplayGain {
        ReplayGain {
            track_gain: Some(-6.0),
            track_peak: None,
            album_gain: Some(-3.0),
            album_peak: None,
        }
    }

    fn decibels(factor: f32) -> f32 {
        20.0 * factor.log10()
    }

    // nornheim: SOFT-34/AC5
    #[test]
    fn track_mode_plays_a_track_at_its_own_adjustment() {
        let factor = factor(&settings(ReplayGainMode::Track, -18.0), &stored());

        assert!((decibels(factor) + 6.0).abs() < 0.001, "{factor}");
    }

    // nornheim: SOFT-34/AC5
    #[test]
    fn album_mode_plays_a_track_at_its_albums_adjustment() {
        let factor = factor(&settings(ReplayGainMode::Album, -18.0), &stored());

        assert!((decibels(factor) + 3.0).abs() < 0.001, "{factor}");
    }

    // nornheim: SOFT-34/AC5
    #[test]
    fn album_mode_uses_the_tracks_adjustment_where_the_albums_is_not_stored() {
        let stored = ReplayGain {
            album_gain: None,
            ..stored()
        };

        let factor = factor(&settings(ReplayGainMode::Album, -18.0), &stored);

        assert!((decibels(factor) + 6.0).abs() < 0.001, "{factor}");
    }

    // nornheim: SOFT-117/AC1
    #[test]
    fn level_4_lu_above_the_reference_plays_a_track_4_db_louder_than_its_adjustment() {
        let factor = factor(&settings(ReplayGainMode::Track, -14.0), &stored());

        assert!((decibels(factor) + 2.0).abs() < 0.001, "{factor}");
    }

    // nornheim: SOFT-34/AC5
    #[test]
    fn off_plays_a_track_as_it_is() {
        assert_eq!(
            factor(&settings(ReplayGainMode::Off, -14.0), &stored()),
            1.0
        );
    }

    // nornheim: SOFT-34/AC5
    #[test]
    fn track_with_no_adjustment_stored_is_played_as_it_is() {
        assert_eq!(
            factor(
                &settings(ReplayGainMode::Track, -14.0),
                &ReplayGain::default()
            ),
            1.0
        );
    }

    // nornheim: SOFT-34/AC5, SOFT-117/AC6
    #[test]
    fn factor_is_held_down_so_that_the_stored_peak_stays_within_full_scale() {
        let stored = ReplayGain {
            track_gain: Some(6.0),
            track_peak: Some(0.8),
            ..ReplayGain::default()
        };

        let factor = factor(&settings(ReplayGainMode::Track, -18.0), &stored);

        assert_eq!(factor, 1.25);
    }
}
