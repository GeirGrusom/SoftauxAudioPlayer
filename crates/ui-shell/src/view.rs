//! What the views show, worked out from the state. Nothing here touches the
//! window, so all of it can be tested without one.

use std::time::Duration;

use softaux_library::TrackRef;
use softaux_library::metadata::TrackMetadata;
use softaux_playback_core::state::{DropoutCause, EntryId, Notice, SlotId, State};

/// A length of time as a listener reads it: `3:07`, or `1:02:03` from an
/// hour on.
pub fn format_time(time: Duration) -> String {
    let seconds = time.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// The name of a track's file, for when nothing else is known about it.
pub fn file_name(track: &TrackRef) -> String {
    track.path.file_name().map_or_else(
        || track.path.to_string_lossy().into_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The two lines a track is shown with. Without metadata the first is the
/// file's name and the second the folder it is in: a track must be
/// presentable before its tags have been read, and when they never are.
pub fn track_lines(track: &TrackRef, metadata: Option<&TrackMetadata>) -> (String, String) {
    let folder = || {
        track
            .path
            .parent()
            .and_then(|folder| folder.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let Some(metadata) = metadata else {
        return (file_name(track), folder());
    };
    let title = metadata.title.clone().unwrap_or_else(|| file_name(track));
    let subtitle = match (&metadata.artist, &metadata.album) {
        (Some(artist), Some(album)) => format!("{artist} — {album}"),
        (Some(one), None) | (None, Some(one)) => one.clone(),
        (None, None) => folder(),
    };
    (title, subtitle)
}

/// Where playback is now, given where it was reported to be a while ago.
/// While a track plays the position moves on with the clock, `speed` times
/// as fast, up to the track's length; otherwise it stays where it was
/// reported. An effect that plays audio faster or slower makes the speed
/// another than 1.
pub fn displayed_position(
    reported: Duration,
    since_report: Duration,
    playing: bool,
    speed: f32,
    length: Option<Duration>,
) -> Duration {
    if !playing {
        return reported;
    }
    let position = reported + since_report.mul_f32(speed);
    length.map_or(position, |length| position.min(length))
}

/// The slowest and the fastest a position is taken to move.
const SPEEDS: std::ops::RangeInclusive<f32> = 0.2..=5.0;

/// How fast the position moves, from two reports of it: how far it moved
/// for the time that passed. A report that is not a step along the same
/// track at a believable speed, as after a seek or with the next track,
/// says nothing, and the speed is then 1.
pub fn speed_between(earlier: Duration, later: Duration, apart: Duration) -> f32 {
    if apart.is_zero() || later < earlier {
        return 1.0;
    }
    let speed = (later - earlier).as_secs_f32() / apart.as_secs_f32();
    if SPEEDS.contains(&speed) { speed } else { 1.0 }
}

/// What a notice is about and where following it leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeTarget {
    Nothing,
    /// A queue entry.
    Entry(EntryId),
    /// A slot of the chain.
    Slot(SlotId),
    /// The plugins view.
    Plugins,
    /// The visualization view.
    Visualization,
}

/// The kinds of notice, as the view tells them apart to word them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Unplayable,
    StoppedAfterFailures,
    DropoutSlot,
    DropoutDecoder,
    DropoutSystem,
    PluginSwitchedOff,
    NoFormats,
    NoAudioOutput,
    VisualizerStopped,
    InstallFailed,
    RemoveFailed,
    StateUnreadable,
    LibraryRemade,
    FolderUnwatched,
}

/// A notice as the view shows it. The words around the subject and the
/// detail are the view's, so that they can be translated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeView {
    pub kind: NoticeKind,
    pub subject: String,
    pub detail: String,
    pub target: NoticeTarget,
}

/// The name of an installed plugin, or its id when it is not installed.
fn plugin_name(state: &State, id: &str) -> String {
    state
        .plugins
        .get(id)
        .map_or_else(|| id.to_owned(), |plugin| plugin.name.clone())
}

pub fn notice_view(notice: &Notice, state: &State) -> NoticeView {
    let view = |kind, subject: String, detail: String, target| NoticeView {
        kind,
        subject,
        detail,
        target,
    };
    match notice {
        Notice::Unplayable { entry, reason } => view(
            NoticeKind::Unplayable,
            state
                .queue
                .entry(*entry)
                .map(|entry| file_name(&entry.track))
                .unwrap_or_default(),
            reason.clone(),
            NoticeTarget::Entry(*entry),
        ),
        Notice::StoppedAfterFailures { failures } => view(
            NoticeKind::StoppedAfterFailures,
            String::new(),
            failures.to_string(),
            NoticeTarget::Nothing,
        ),
        Notice::Dropout(DropoutCause::Slot(slot)) => view(
            NoticeKind::DropoutSlot,
            state
                .chain
                .iter()
                .find(|candidate| candidate.id == *slot)
                .map(|slot| plugin_name(state, &slot.plugin))
                .unwrap_or_default(),
            String::new(),
            NoticeTarget::Slot(*slot),
        ),
        Notice::Dropout(DropoutCause::Decoder(decoder)) => view(
            NoticeKind::DropoutDecoder,
            plugin_name(state, decoder),
            String::new(),
            NoticeTarget::Plugins,
        ),
        Notice::Dropout(DropoutCause::System) => view(
            NoticeKind::DropoutSystem,
            String::new(),
            String::new(),
            NoticeTarget::Nothing,
        ),
        Notice::PluginSwitchedOff {
            slot,
            plugin,
            reason,
        } => view(
            NoticeKind::PluginSwitchedOff,
            plugin_name(state, plugin),
            reason.clone(),
            NoticeTarget::Slot(*slot),
        ),
        Notice::NoAudioOutput { reason } => view(
            NoticeKind::NoAudioOutput,
            String::new(),
            reason.clone(),
            NoticeTarget::Nothing,
        ),
        Notice::NoFormats => view(
            NoticeKind::NoFormats,
            String::new(),
            String::new(),
            NoticeTarget::Plugins,
        ),
        Notice::VisualizerStopped { plugin, reason } => view(
            NoticeKind::VisualizerStopped,
            plugin_name(state, plugin),
            reason.clone(),
            NoticeTarget::Visualization,
        ),
        Notice::PluginInstallFailed { package, reason } => view(
            NoticeKind::InstallFailed,
            package
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            reason.clone(),
            NoticeTarget::Plugins,
        ),
        Notice::PluginRemoveFailed { plugin, reason } => view(
            NoticeKind::RemoveFailed,
            plugin_name(state, plugin),
            reason.clone(),
            NoticeTarget::Plugins,
        ),
        Notice::SavedStateUnreadable { file, reason, .. } => view(
            NoticeKind::StateUnreadable,
            file.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            reason.clone(),
            NoticeTarget::Nothing,
        ),
        Notice::LibraryRemade { reason, .. } => view(
            NoticeKind::LibraryRemade,
            String::new(),
            reason.clone(),
            NoticeTarget::Nothing,
        ),
        Notice::MusicFolderUnwatched { folder, reason } => view(
            NoticeKind::FolderUnwatched,
            folder.to_string_lossy().into_owned(),
            reason.clone(),
            NoticeTarget::Nothing,
        ),
    }
}

#[cfg(test)]
mod tests {
    use softaux_playback_core::state::{Queue, QueueEntry};

    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn track() -> TrackRef {
        TrackRef::file("/music/Kind of Blue/01 So What.flac")
    }

    // nornheim: SOFT-30/AC9
    #[test]
    fn time_under_an_hour_is_minutes_and_two_digit_seconds() {
        assert_eq!(format_time(Duration::from_secs(187)), "3:07");
    }

    // nornheim: SOFT-30/AC9
    #[test]
    fn time_from_an_hour_on_has_hours_and_two_digit_minutes() {
        assert_eq!(format_time(Duration::from_secs(3723)), "1:02:03");
    }

    // nornheim: SOFT-30/AC9, SOFT-31/AC2
    #[test]
    fn track_without_metadata_is_shown_by_its_file_and_folder() {
        assert_eq!(
            track_lines(&track(), None),
            ("01 So What.flac".to_owned(), "Kind of Blue".to_owned())
        );
    }

    // nornheim: SOFT-30/AC9
    #[test]
    fn track_with_tags_is_shown_by_its_title_and_its_artist_and_album() {
        let metadata = TrackMetadata {
            title: Some("So What".into()),
            artist: Some("Miles Davis".into()),
            album: Some("Kind of Blue".into()),
            ..TrackMetadata::default()
        };

        assert_eq!(
            track_lines(&track(), Some(&metadata)),
            (
                "So What".to_owned(),
                "Miles Davis — Kind of Blue".to_owned()
            )
        );
    }

    // nornheim: SOFT-30/AC9
    #[test]
    fn track_whose_tags_have_no_title_keeps_its_file_name_as_title() {
        let metadata = TrackMetadata {
            artist: Some("Miles Davis".into()),
            ..TrackMetadata::default()
        };

        assert_eq!(
            track_lines(&track(), Some(&metadata)),
            ("01 So What.flac".to_owned(), "Miles Davis".to_owned())
        );
    }

    // nornheim: SOFT-30/AC4
    #[test]
    fn position_moves_on_with_the_clock_while_playing() {
        let shown = displayed_position(10 * SECOND, SECOND / 4, true, 1.0, Some(60 * SECOND));

        assert_eq!(shown, Duration::from_millis(10_250));
    }

    // nornheim: SOFT-76/AC3
    #[test]
    fn position_at_double_speed_moves_on_two_seconds_for_each_second_that_passes() {
        let shown = displayed_position(10 * SECOND, SECOND, true, 2.0, Some(60 * SECOND));

        assert_eq!(shown, 12 * SECOND);
    }

    // nornheim: SOFT-76/AC3
    #[test]
    fn speed_between_two_reports_is_how_far_the_position_moved_for_the_time_that_passed() {
        let speed = speed_between(10 * SECOND, 11 * SECOND, SECOND / 2);

        assert_eq!(speed, 2.0);
    }

    // nornheim: SOFT-76/AC3
    #[test]
    fn speed_between_two_reports_with_the_position_gone_back_is_one() {
        let speed = speed_between(30 * SECOND, 5 * SECOND, SECOND / 2);

        assert_eq!(speed, 1.0);
    }

    // nornheim: SOFT-76/AC3
    #[test]
    fn speed_between_two_reports_a_seek_apart_is_one() {
        let speed = speed_between(5 * SECOND, 50 * SECOND, SECOND / 2);

        assert_eq!(speed, 1.0);
    }

    // nornheim: SOFT-30/AC4
    #[test]
    fn position_stays_where_it_was_reported_while_not_playing() {
        let shown = displayed_position(10 * SECOND, 5 * SECOND, false, 1.0, Some(60 * SECOND));

        assert_eq!(shown, 10 * SECOND);
    }

    // nornheim: SOFT-30/AC4
    #[test]
    fn position_does_not_pass_the_end_of_the_track() {
        let shown = displayed_position(59 * SECOND, 5 * SECOND, true, 1.0, Some(60 * SECOND));

        assert_eq!(shown, 60 * SECOND);
    }

    // nornheim: SOFT-30/AC4
    #[test]
    fn position_of_a_track_without_a_length_moves_on_without_end() {
        let shown = displayed_position(59 * SECOND, 5 * SECOND, true, 1.0, None);

        assert_eq!(shown, 64 * SECOND);
    }

    // nornheim: SOFT-30/AC5
    #[test]
    fn notice_of_an_unplayable_track_names_its_file_and_links_to_its_entry() {
        let state = State {
            queue: Queue {
                entries: vec![QueueEntry {
                    id: EntryId(4),
                    track: track(),
                    unplayable: None,
                }],
                ..Queue::default()
            },
            ..State::default()
        };
        let notice = Notice::Unplayable {
            entry: EntryId(4),
            reason: "the file is missing".into(),
        };

        assert_eq!(
            notice_view(&notice, &state),
            NoticeView {
                kind: NoticeKind::Unplayable,
                subject: "01 So What.flac".into(),
                detail: "the file is missing".into(),
                target: NoticeTarget::Entry(EntryId(4)),
            }
        );
    }

    // nornheim: SOFT-30/AC5
    #[test]
    fn notice_of_a_plugin_switched_off_links_to_its_slot() {
        let notice = Notice::PluginSwitchedOff {
            slot: SlotId(2),
            plugin: "org.example.eq".into(),
            reason: "it trapped".into(),
        };

        assert_eq!(
            notice_view(&notice, &State::default()),
            NoticeView {
                kind: NoticeKind::PluginSwitchedOff,
                subject: "org.example.eq".into(),
                detail: "it trapped".into(),
                target: NoticeTarget::Slot(SlotId(2)),
            }
        );
    }

    // nornheim: SOFT-30/AC5
    #[test]
    fn notice_of_a_dropout_put_down_to_a_decoder_names_the_decoder() {
        let notice = Notice::Dropout(DropoutCause::Decoder("org.example.slow".into()));

        let view = notice_view(&notice, &State::default());

        assert_eq!(
            (view.kind, view.subject.as_str()),
            (NoticeKind::DropoutDecoder, "org.example.slow")
        );
    }

    // nornheim: SOFT-80/AC4
    #[test]
    fn notice_of_the_library_made_again_gives_the_reason_as_its_detail() {
        let notice = Notice::LibraryRemade {
            moved_to: "/data/library.db.aside".into(),
            reason: "file is not a database".into(),
        };

        let view = notice_view(&notice, &State::default());

        assert_eq!(
            (view.kind, view.detail.as_str()),
            (NoticeKind::LibraryRemade, "file is not a database")
        );
    }
}
