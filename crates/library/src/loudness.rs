//! How much louder or quieter a track is to be played: from its ReplayGain
//! tags where it has them, and from what the player measured where not.
//!
//! Design: "Loudness Measurement Design" in Nornheim Architect.

use std::path::PathBuf;
use std::sync::Arc;

use softaux_loudness::METHOD;

use crate::database::measured::{AlbumMeasured, Measured};
use crate::database::{DatabaseError, Reader};
use crate::metadata::{ReplayGain, TrackMetadata};
use crate::source::local;
use crate::tags::TagSource;
use crate::track::TrackRef;

/// The loudness ReplayGain brings tracks to, in LUFS. What is measured is
/// brought to the same, so that it is the same kind of adjustment as one
/// read from a tag.
pub const REFERENCE: f64 = -18.0;

/// Finds tracks' loudness adjustments. It reads the track's file and the
/// database, so it is not for a thread that must not wait.
pub struct Adjustments {
    tags: Arc<dyn TagSource>,
    /// Where the Library's database is.
    database: PathBuf,
}

impl Adjustments {
    pub fn new(tags: Arc<dyn TagSource>, database: PathBuf) -> Self {
        Self { tags, database }
    }

    /// The adjustments for a track. One that has neither tags nor been
    /// measured has none, and is played as it is. So is one whose tags
    /// cannot be read.
    pub fn of(&self, track: &TrackRef) -> ReplayGain {
        let tagged = self
            .tags
            .metadata(track)
            .map(|raw| TrackMetadata::from_decoder(&raw.tags, &raw.facts).replay_gain)
            .unwrap_or_default();
        let (own, album) = self.measured(track).unwrap_or_default();
        together(tagged, own.as_ref(), album)
    }

    /// What was measured of a track, as its file is now, and of its album.
    fn measured(
        &self,
        track: &TrackRef,
    ) -> Result<(Option<Measured>, Option<AlbumMeasured>), DatabaseError> {
        let reader = Reader::open(&self.database)?;
        let item = local::item(&track.path);
        // What was measured of a file that has changed since is of another
        // recording, for all that is known.
        let now = local::stamp_of(&track.path).ok();
        if now.is_none() || reader.stamp(&item)? != now {
            return Ok((None, None));
        }
        let own = reader
            .measuring(&item, track.subsong)?
            .filter(|measuring| measuring.method == METHOD)
            .and_then(|measuring| measuring.measured);
        let album = reader.album_measured(METHOD, &item, track.subsong)?;
        Ok((own, album))
    }
}

/// The adjustment, in decibels, that brings audio this loud to
/// [`REFERENCE`].
fn gain(loudness: f64) -> f32 {
    (REFERENCE - loudness) as f32
}

/// A track's adjustments from its tags and from what was measured. Its own
/// comes from its tag if there is one. Its album's comes from the
/// measurements if there are any: they are made only of an album in which
/// some track has no tag for it, and an album is adjusted by one source.
fn together(
    tagged: ReplayGain,
    own: Option<&Measured>,
    album: Option<AlbumMeasured>,
) -> ReplayGain {
    let mut adjustments = tagged;
    if tagged.track_gain.is_none()
        && let Some(own) = own
        && let Some(loudness) = own.loudness
    {
        adjustments.track_gain = Some(gain(loudness));
        adjustments.track_peak = Some(own.peak);
    }
    if let Some(album) = album
        && let Some(loudness) = album.loudness
    {
        adjustments.album_gain = Some(gain(loudness));
        adjustments.album_peak = Some(album.peak);
    }
    adjustments
}

#[cfg(test)]
mod tests {
    use softaux_loudness::Counts;
    use tempfile::TempDir;

    use super::*;
    use crate::database::measured::{Measuring, Piece};
    use crate::database::{Change, Database, FILE_NAME, Stored};
    use crate::tags::{RawMetadata, RawPicture};

    const TAGGED: ReplayGain = ReplayGain {
        track_gain: Some(-6.0),
        track_peak: Some(0.9),
        album_gain: Some(-5.0),
        album_peak: Some(0.95),
    };
    const UNTAGGED: ReplayGain = ReplayGain {
        track_gain: None,
        track_peak: None,
        album_gain: None,
        album_peak: None,
    };

    /// A track measured at −10 LUFS with a peak of a half.
    fn measured() -> Measured {
        Measured {
            loudness: Some(-10.0),
            peak: 0.5,
            counts: Counts::default(),
        }
    }

    const ALBUM: AlbumMeasured = AlbumMeasured {
        loudness: Some(-12.0),
        peak: 0.75,
    };

    // nornheim: SOFT-108/AC1
    #[test]
    fn track_with_no_tags_measured_at_minus_10_lufs_is_adjusted_by_minus_8_db_with_its_peak() {
        assert_eq!(
            together(UNTAGGED, Some(&measured()), None),
            ReplayGain {
                track_gain: Some(-8.0),
                track_peak: Some(0.5),
                ..UNTAGGED
            }
        );
    }

    // nornheim: SOFT-108/AC2
    #[test]
    fn track_with_tags_and_a_measurement_is_adjusted_by_its_tags() {
        assert_eq!(together(TAGGED, Some(&measured()), None), TAGGED);
    }

    // nornheim: SOFT-108/AC3
    #[test]
    fn track_of_an_album_that_is_measured_has_the_albums_adjustment_and_peak() {
        assert_eq!(
            together(UNTAGGED, Some(&measured()), Some(ALBUM)),
            ReplayGain {
                track_gain: Some(-8.0),
                track_peak: Some(0.5),
                album_gain: Some(-6.0),
                album_peak: Some(0.75),
            }
        );
    }

    // nornheim: SOFT-108/AC2
    #[test]
    fn tagged_track_of_an_album_that_is_measured_has_its_own_tag_and_the_measured_albums() {
        assert_eq!(
            together(TAGGED, Some(&measured()), Some(ALBUM)),
            ReplayGain {
                track_gain: Some(-6.0),
                track_peak: Some(0.9),
                album_gain: Some(-6.0),
                album_peak: Some(0.75),
            }
        );
    }

    // nornheim: SOFT-108/AC4
    #[test]
    fn track_with_neither_tags_nor_a_measurement_has_no_adjustment() {
        assert_eq!(together(UNTAGGED, None, None), UNTAGGED);
    }

    // nornheim: SOFT-108
    #[test]
    fn track_measured_as_silent_has_no_adjustment() {
        let silent = Measured {
            loudness: None,
            peak: 0.0,
            counts: Counts::default(),
        };

        assert_eq!(together(UNTAGGED, Some(&silent), None), UNTAGGED);
    }

    struct NoTags;

    impl TagSource for NoTags {
        fn metadata(&self, _track: &TrackRef) -> Result<RawMetadata, String> {
            Ok(RawMetadata::default())
        }

        fn pictures(&self, _track: &TrackRef) -> Result<Vec<RawPicture>, String> {
            Ok(Vec::new())
        }
    }

    /// A file in a database that has it as read and measured.
    fn measured_file() -> (TempDir, TrackRef, Adjustments) {
        let folder = TempDir::new().unwrap();
        let track = TrackRef::file(folder.path().join("a.flac"));
        std::fs::write(&track.path, b"audio").unwrap();
        let path = folder.path().join(FILE_NAME);
        let (mut database, _) = Database::open(&path).unwrap();
        let item = local::item(&track.path);
        let stamp = local::stamp_of(&track.path).unwrap();
        database
            .apply(
                &[
                    Change::Read(Box::new(Stored {
                        item: item.clone(),
                        root: None,
                        subsong: 0,
                        stamp: stamp.clone(),
                        outcome: Ok(TrackMetadata::default()),
                    })),
                    Change::Measured(
                        Piece {
                            item,
                            subsong: 0,
                            stamp,
                        },
                        Measuring {
                            method: METHOD,
                            measured: Some(measured()),
                        },
                    ),
                ],
                1000,
            )
            .unwrap();
        let adjustments = Adjustments::new(Arc::new(NoTags), path);
        (folder, track, adjustments)
    }

    // nornheim: SOFT-108/AC1
    #[test]
    fn untagged_file_is_adjusted_by_what_the_database_has_measured_of_it() {
        let (_folder, track, adjustments) = measured_file();

        assert_eq!(
            adjustments.of(&track),
            ReplayGain {
                track_gain: Some(-8.0),
                track_peak: Some(0.5),
                ..UNTAGGED
            }
        );
    }

    // nornheim: SOFT-108/AC4
    #[test]
    fn file_that_has_changed_since_it_was_measured_has_no_adjustment() {
        let (_folder, track, adjustments) = measured_file();

        std::fs::write(&track.path, b"other audio, of another length").unwrap();

        assert_eq!(adjustments.of(&track), UNTAGGED);
    }
}
