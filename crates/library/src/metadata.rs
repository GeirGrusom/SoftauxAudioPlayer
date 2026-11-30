//! What is known about a track: its tags and what the decoder says about
//! the file.
//!
//! Tags are plugin output and are treated as untrusted: values are cut to a
//! length, control characters are removed, and numbers are read leniently.

use std::time::Duration;

/// The most characters kept of a tag value.
pub const VALUE_CHARS: usize = 1024;

/// The most tags outside the standard set kept for a track.
pub const OTHER_TAGS: usize = 256;

/// The standard tag keys, as the plugin SDK defines them.
pub mod keys {
    pub const TITLE: &str = "title";
    pub const ARTIST: &str = "artist";
    pub const ALBUM: &str = "album";
    pub const ALBUM_ARTIST: &str = "album-artist";
    pub const TRACK_NUMBER: &str = "track-number";
    pub const DISC_NUMBER: &str = "disc-number";
    pub const DATE: &str = "date";
    pub const GENRE: &str = "genre";
    pub const COMMENT: &str = "comment";
    pub const REPLAYGAIN_TRACK_GAIN: &str = "replaygain-track-gain";
    pub const REPLAYGAIN_TRACK_PEAK: &str = "replaygain-track-peak";
    pub const REPLAYGAIN_ALBUM_GAIN: &str = "replaygain-album-gain";
    pub const REPLAYGAIN_ALBUM_PEAK: &str = "replaygain-album-peak";
}

/// The loudness adjustments stored with a track.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ReplayGain {
    /// In decibels.
    pub track_gain: Option<f32>,
    /// As a linear sample value.
    pub track_peak: Option<f32>,
    pub album_gain: Option<f32>,
    pub album_peak: Option<f32>,
}

/// What the decoder says about a file, apart from its tags.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceFacts {
    pub sample_rate: u32,
    /// The length in frames at `sample_rate`, when the track has one.
    pub frames: Option<u64>,
    pub format_name: String,
    pub bits_per_sample: Option<u32>,
    pub bit_rate: Option<u32>,
    pub lossless: bool,
    /// How many pieces the file holds; 1 for ordinary files.
    pub subsongs: u32,
}

/// A track's metadata. Always a snapshot: the file may have changed since.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TrackMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    /// How many tracks the album has, when the tag says ("3/12").
    pub track_total: Option<u32>,
    pub disc_number: Option<u32>,
    pub disc_total: Option<u32>,
    pub date: Option<String>,
    pub genre: Option<String>,
    pub comment: Option<String>,
    pub replay_gain: ReplayGain,
    /// Tags outside the standard set, by the format's own key.
    pub other: Vec<(String, String)>,
    pub duration: Option<Duration>,
    pub format_name: String,
    pub sample_rate: u32,
    pub bits_per_sample: Option<u32>,
    pub bit_rate: Option<u32>,
    pub lossless: bool,
    pub subsongs: u32,
}

/// A tag value made safe to show: without control characters, without
/// space at its ends, and no longer than [`VALUE_CHARS`]. `None` when
/// nothing is left.
pub fn clean(value: &str) -> Option<String> {
    let cleaned: String = value
        .chars()
        .filter(|character| !character.is_control())
        .take(VALUE_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// A number, and the total after a slash when there is one: "3", "03/12",
/// " 3 / 12 ". What cannot be read is `None`.
pub fn number_of_total(value: &str) -> (Option<u32>, Option<u32>) {
    let mut parts = value.splitn(2, '/');
    let mut read = || {
        let digits: String = parts
            .next()?
            .trim()
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().ok()
    };
    let number = read();
    (number, read())
}

/// A ReplayGain value: a number, with or without "dB" after it.
pub fn gain(value: &str) -> Option<f32> {
    let value = value.trim();
    let number = value
        .strip_suffix("dB")
        .or_else(|| value.strip_suffix("db"))
        .or_else(|| value.strip_suffix("DB"))
        .unwrap_or(value)
        .trim();
    number.parse::<f32>().ok().filter(|gain| gain.is_finite())
}

impl TrackMetadata {
    /// Builds metadata from what a decoder returned. The standard keys fill
    /// the typed fields, the first of each winning; other keys are kept as
    /// text.
    pub fn from_decoder(tags: &[(String, String)], facts: &SourceFacts) -> Self {
        let mut metadata = Self {
            duration: facts
                .frames
                .filter(|_| facts.sample_rate > 0)
                .map(|frames| {
                    Duration::from_micros(
                        (u128::from(frames) * 1_000_000 / u128::from(facts.sample_rate)) as u64,
                    )
                }),
            format_name: clean(&facts.format_name).unwrap_or_default(),
            sample_rate: facts.sample_rate,
            bits_per_sample: facts.bits_per_sample,
            bit_rate: facts.bit_rate,
            lossless: facts.lossless,
            subsongs: facts.subsongs.max(1),
            ..Self::default()
        };
        for (key, value) in tags {
            let Some(value) = clean(value) else { continue };
            let text = |field: &mut Option<String>| {
                if field.is_none() {
                    *field = Some(value.clone());
                }
            };
            match key.as_str() {
                keys::TITLE => text(&mut metadata.title),
                keys::ARTIST => text(&mut metadata.artist),
                keys::ALBUM => text(&mut metadata.album),
                keys::ALBUM_ARTIST => text(&mut metadata.album_artist),
                keys::DATE => text(&mut metadata.date),
                keys::GENRE => text(&mut metadata.genre),
                keys::COMMENT => text(&mut metadata.comment),
                keys::TRACK_NUMBER => {
                    if metadata.track_number.is_none() {
                        (metadata.track_number, metadata.track_total) = number_of_total(&value);
                    }
                }
                keys::DISC_NUMBER => {
                    if metadata.disc_number.is_none() {
                        (metadata.disc_number, metadata.disc_total) = number_of_total(&value);
                    }
                }
                keys::REPLAYGAIN_TRACK_GAIN => {
                    metadata.replay_gain.track_gain =
                        metadata.replay_gain.track_gain.or(gain(&value));
                }
                keys::REPLAYGAIN_TRACK_PEAK => {
                    metadata.replay_gain.track_peak =
                        metadata.replay_gain.track_peak.or(gain(&value));
                }
                keys::REPLAYGAIN_ALBUM_GAIN => {
                    metadata.replay_gain.album_gain =
                        metadata.replay_gain.album_gain.or(gain(&value));
                }
                keys::REPLAYGAIN_ALBUM_PEAK => {
                    metadata.replay_gain.album_peak =
                        metadata.replay_gain.album_peak.or(gain(&value));
                }
                _ => {
                    if metadata.other.len() < OTHER_TAGS
                        && let Some(key) = clean(key)
                    {
                        metadata.other.push((key, value));
                    }
                }
            }
        }
        metadata
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn facts() -> SourceFacts {
        SourceFacts {
            sample_rate: 44_100,
            frames: Some(441_000),
            format_name: "FLAC".into(),
            bits_per_sample: Some(16),
            bit_rate: Some(900_000),
            lossless: true,
            subsongs: 1,
        }
    }

    fn from(pairs: &[(&str, &str)]) -> TrackMetadata {
        TrackMetadata::from_decoder(&tags(pairs), &facts())
    }

    // nornheim: SOFT-25/AC4
    #[test]
    fn standard_text_keys_fill_their_fields() {
        let metadata = from(&[
            ("title", "So What"),
            ("artist", "Miles Davis"),
            ("album", "Kind of Blue"),
            ("album-artist", "Miles Davis Sextet"),
            ("date", "1959-08-17"),
            ("genre", "Jazz"),
            ("comment", "Remastered"),
        ]);

        assert_eq!(
            [
                metadata.title,
                metadata.artist,
                metadata.album,
                metadata.album_artist,
                metadata.date,
                metadata.genre,
                metadata.comment,
            ]
            .map(Option::unwrap_or_default),
            [
                "So What",
                "Miles Davis",
                "Kind of Blue",
                "Miles Davis Sextet",
                "1959-08-17",
                "Jazz",
                "Remastered",
            ]
        );
    }

    // nornheim: SOFT-25/AC4
    #[test]
    fn track_number_with_a_total_fills_both_numbers() {
        let metadata = from(&[("track-number", "03/12")]);

        assert_eq!(
            (metadata.track_number, metadata.track_total),
            (Some(3), Some(12))
        );
    }

    // nornheim: SOFT-25/AC4
    #[test]
    fn disc_number_without_a_total_fills_the_number_only() {
        let metadata = from(&[("disc-number", " 2 ")]);

        assert_eq!((metadata.disc_number, metadata.disc_total), (Some(2), None));
    }

    // nornheim: SOFT-25/AC4
    #[test]
    fn track_number_that_is_not_a_number_is_left_unset() {
        assert_eq!(from(&[("track-number", "A1")]).track_number, None);
    }

    // nornheim: SOFT-25/AC4
    #[test]
    fn replay_gain_values_are_read_with_or_without_the_unit() {
        let metadata = from(&[
            ("replaygain-track-gain", "-6.5 dB"),
            ("replaygain-track-peak", "0.988"),
            ("replaygain-album-gain", "+1.25dB"),
        ]);

        assert_eq!(
            metadata.replay_gain,
            ReplayGain {
                track_gain: Some(-6.5),
                track_peak: Some(0.988),
                album_gain: Some(1.25),
                album_peak: None,
            }
        );
    }

    // nornheim: SOFT-25/AC4
    #[test]
    fn key_outside_the_standard_set_is_kept_as_text_under_its_own_key() {
        let metadata = from(&[("title", "So What"), ("composer", "Miles Davis")]);

        assert_eq!(
            metadata.other,
            [("composer".to_owned(), "Miles Davis".to_owned())]
        );
    }

    // nornheim: SOFT-25/AC4
    #[test]
    fn first_value_of_a_key_given_twice_is_the_one_kept() {
        assert_eq!(
            from(&[("title", "First"), ("title", "Second")])
                .title
                .as_deref(),
            Some("First")
        );
    }

    // nornheim: SOFT-25/AC4
    #[test]
    fn control_characters_are_taken_out_of_a_value() {
        assert_eq!(
            from(&[("title", "So\u{0} What\u{1b}[31m\n")])
                .title
                .as_deref(),
            Some("So What[31m")
        );
    }

    // nornheim: SOFT-25/AC4
    #[test]
    fn value_longer_than_the_limit_is_cut_to_the_limit() {
        let long = "é".repeat(VALUE_CHARS + 500);

        let title = from(&[("title", &long)]).title.unwrap();

        assert_eq!(title.chars().count(), VALUE_CHARS);
    }

    // nornheim: SOFT-25/AC4
    #[test]
    fn value_of_nothing_but_space_leaves_the_field_unset() {
        assert_eq!(from(&[("title", "  \t ")]).title, None);
    }

    // nornheim: SOFT-25
    #[test]
    fn duration_is_the_frames_at_the_sample_rate() {
        assert_eq!(from(&[]).duration, Some(Duration::from_secs(10)));
    }

    // nornheim: SOFT-25
    #[test]
    fn source_without_a_length_has_no_duration() {
        let facts = SourceFacts {
            frames: None,
            ..facts()
        };

        assert_eq!(TrackMetadata::from_decoder(&[], &facts).duration, None);
    }

    // nornheim: SOFT-25
    #[test]
    fn format_facts_are_carried_over_from_the_decoder() {
        let metadata = from(&[]);

        assert_eq!(
            (
                metadata.format_name.as_str(),
                metadata.bits_per_sample,
                metadata.bit_rate,
                metadata.lossless,
                metadata.subsongs
            ),
            ("FLAC", Some(16), Some(900_000), true, 1)
        );
    }
}
