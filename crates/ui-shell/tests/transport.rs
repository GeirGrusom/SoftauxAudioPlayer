//! The transport view and the notices, driven through the window's
//! controls by their accessible names.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model};
use softaux_library::cover::CoverImage;
use softaux_library::metadata::TrackMetadata;
use softaux_library::reading::Priority;
use softaux_library::service::LibraryEvent;
use softaux_playback_core::core::Command;
use softaux_playback_core::state::{
    Change, EntryId, Notice, Output, PlayState, Repeat, Settings, State, Transport,
};
use softaux_ui_shell::shell::NOTICES_SHOWN;
use softaux_ui_shell::ui;

use common::{Request, empty, playing, queue, showing, track};

fn transport(rig: &common::Rig) -> ui::Transport<'_> {
    rig.shell.window().global::<ui::Transport>()
}

// What is shown

// nornheim: SOFT-30/AC9
#[test]
fn current_track_is_shown_by_its_file_name_before_its_tags_have_been_read() {
    let rig = showing(playing());

    assert_eq!(transport(&rig).get_title(), "02 Track.flac");
}

// nornheim: SOFT-30/AC9
#[test]
fn current_track_is_shown_by_its_title_once_its_tags_arrive() {
    let rig = showing(playing());

    rig.shell.library_event(LibraryEvent::Metadata {
        ticket: 0,
        track: track(2),
        result: Ok(Arc::new(TrackMetadata {
            title: Some("So What".into()),
            artist: Some("Miles Davis".into()),
            ..TrackMetadata::default()
        })),
    });

    assert_eq!(
        (
            transport(&rig).get_title().as_str().to_owned(),
            transport(&rig).get_subtitle().as_str().to_owned()
        ),
        ("So What".to_owned(), "Miles Davis".to_owned())
    );
}

// nornheim: SOFT-30
#[test]
fn tags_of_the_current_track_are_asked_for_ahead_of_everything_else() {
    let rig = showing(playing());

    let asked: Vec<_> = rig
        .requests
        .borrow()
        .iter()
        .filter_map(|request| match request {
            Request::Metadata(_, track, priority) => Some((track.clone(), *priority)),
            _ => None,
        })
        .collect();
    assert_eq!(asked, [(track(2), Priority::Playing)]);
}

// nornheim: SOFT-30/AC9
#[test]
fn duration_is_shown_as_minutes_and_seconds() {
    let rig = showing(playing());

    assert_eq!(transport(&rig).get_duration_text(), "3:00");
}

// nornheim: SOFT-30/AC8
#[test]
fn play_state_shown_is_the_last_one_published() {
    let rig = showing(playing());
    for state in [PlayState::Paused, PlayState::Playing, PlayState::Paused] {
        rig.shell.apply(&Change::Transport(Transport {
            state,
            ..playing().transport
        }));
    }

    assert_eq!(transport(&rig).get_state(), ui::PlayState::Paused);
}

// nornheim: SOFT-30/AC8
#[test]
fn volume_shown_is_the_one_published() {
    let rig = showing(playing());

    rig.shell.apply(&Change::Output(Output {
        volume: 0.4,
        muted: true,
    }));

    assert_eq!(
        (transport(&rig).get_volume(), transport(&rig).get_muted()),
        (0.4, true)
    );
}

// nornheim: SOFT-30/AC4
#[test]
fn position_shown_moves_on_between_reports_while_a_track_plays() {
    let rig = showing(playing());
    let reported_at = Instant::now();

    rig.shell.tick(reported_at + Duration::from_secs(2));

    // Ten seconds were reported a moment before `reported_at`.
    let shown = transport(&rig).get_position_ms();
    assert!((12_000..12_100).contains(&shown), "{shown} ms were shown");
}

// nornheim: SOFT-30/AC4
#[test]
fn position_shown_stays_put_while_paused() {
    let mut state = playing();
    state.transport.state = PlayState::Paused;
    let rig = showing(state);

    rig.shell.tick(Instant::now() + Duration::from_secs(2));

    assert_eq!(transport(&rig).get_position_ms(), 10_000);
}

// The seek control

// nornheim: SOFT-30/AC9
#[test]
fn track_with_a_length_has_a_seek_control() {
    let rig = showing(playing());

    assert_eq!(rig.controls("Position").len(), 1);
}

// nornheim: SOFT-30/AC9
#[test]
fn track_without_a_length_has_its_seek_control_hidden() {
    let mut state = playing();
    state.transport.duration = None;
    let rig = showing(state);

    assert_eq!(rig.controls("Position").len(), 0);
}

// nornheim: SOFT-30/AC9
#[test]
fn stepping_the_seek_control_forward_seeks_five_seconds_on() {
    let rig = showing(playing());

    rig.control("Position").invoke_accessible_increment_action();

    assert_eq!(rig.commands(), [Command::Seek(Duration::from_secs(15))]);
}

// The buttons

// nornheim: SOFT-30/AC9
#[test]
fn play_button_is_named_pause_while_a_track_plays() {
    let rig = showing(playing());

    assert_eq!(
        (rig.controls("Pause").len(), rig.controls("Play").len()),
        (1, 0)
    );
}

// nornheim: SOFT-30/AC9
#[test]
fn play_button_sends_the_toggle_command() {
    let rig = showing(playing());

    rig.activate("Pause");

    assert_eq!(rig.commands(), [Command::TogglePlay]);
}

// nornheim: SOFT-30/AC9
#[test]
fn stop_button_sends_the_stop_command() {
    let rig = showing(playing());

    rig.activate("Stop");

    assert_eq!(rig.commands(), [Command::Stop]);
}

// nornheim: SOFT-30/AC9
#[test]
fn next_button_sends_the_next_command() {
    let rig = showing(playing());

    rig.activate("Next");

    assert_eq!(rig.commands(), [Command::Next]);
}

// nornheim: SOFT-30/AC9
#[test]
fn previous_button_sends_the_previous_command() {
    let rig = showing(playing());

    rig.activate("Previous");

    assert_eq!(rig.commands(), [Command::Previous]);
}

// nornheim: SOFT-30/AC9
#[test]
fn shuffle_button_turns_shuffle_on() {
    let rig = showing(playing());

    rig.activate("Shuffle");

    assert_eq!(rig.commands(), [Command::SetShuffle(true)]);
}

// nornheim: SOFT-30/AC9
#[test]
fn repeat_button_goes_from_off_to_all() {
    let rig = showing(playing());

    rig.activate("Repeat: off");

    assert_eq!(rig.commands(), [Command::SetRepeat(Repeat::All)]);
}

// nornheim: SOFT-30/AC9
#[test]
fn mute_button_mutes() {
    let rig = showing(playing());

    rig.activate("Mute");

    assert_eq!(rig.commands(), [Command::SetMuted(true)]);
}

// nornheim: SOFT-30/AC9
#[test]
fn stepping_the_volume_control_down_lowers_the_volume_by_a_step() {
    let rig = showing(playing());

    rig.control("Volume").invoke_accessible_decrement_action();

    assert_eq!(rig.commands(), [Command::SetVolume(0.95)]);
}

// Cover art

fn cover_ticket(rig: &common::Rig) -> u64 {
    rig.requests
        .borrow()
        .iter()
        .rev()
        .find_map(|request| match request {
            Request::CoverArt(ticket, ..) => Some(*ticket),
            _ => None,
        })
        .expect("cover art was asked for")
}

fn picture(ticket: u64) -> LibraryEvent {
    LibraryEvent::CoverArt {
        ticket,
        track: track(2),
        size: 256,
        result: Ok(Some(Arc::new(CoverImage {
            width: 2,
            height: 2,
            rgba: vec![255; 16],
        }))),
    }
}

// nornheim: SOFT-30/AC9
#[test]
fn picture_that_arrives_for_the_current_track_is_shown() {
    let rig = showing(playing());

    rig.shell.library_event(picture(cover_ticket(&rig)));

    assert!(transport(&rig).get_has_cover());
}

// nornheim: SOFT-30/AC9
#[test]
fn picture_shown_is_taken_away_when_another_track_becomes_current() {
    let rig = showing(playing());
    rig.shell.library_event(picture(cover_ticket(&rig)));

    rig.shell.apply(&Change::Transport(Transport {
        current: Some(EntryId(3)),
        ..playing().transport
    }));

    assert!(!transport(&rig).get_has_cover());
}

// nornheim: SOFT-30/AC9
#[test]
fn picture_that_arrives_for_a_track_no_longer_current_is_left_unshown() {
    let rig = showing(playing());
    let old = cover_ticket(&rig);
    rig.shell.apply(&Change::Transport(Transport {
        current: Some(EntryId(3)),
        ..playing().transport
    }));

    rig.shell.library_event(picture(old));

    assert!(!transport(&rig).get_has_cover());
}

// The queue, as far as the first window shows it

// nornheim: SOFT-30
#[test]
fn queue_is_shown_with_one_row_for_each_entry() {
    let rig = showing(playing());

    let rows = rig.shell.window().global::<ui::QueueView>().get_rows();

    assert_eq!(rows.row_count(), 3);
}

// nornheim: SOFT-30
#[test]
fn queue_row_of_the_current_entry_is_marked_current() {
    let rig = showing(playing());

    let rows = rig.shell.window().global::<ui::QueueView>().get_rows();

    let current: Vec<bool> = rows.iter().map(|row| row.current).collect();
    assert_eq!(current, [false, true, false]);
}

// nornheim: SOFT-31/AC3
#[test]
fn activating_a_queue_row_plays_its_entry() {
    let rig = showing(playing());

    rig.activate("03 Track.flac");

    assert_eq!(rig.commands(), [Command::PlayEntry(EntryId(3))]);
}

// Notices

fn unplayable() -> Notice {
    Notice::Unplayable {
        entry: EntryId(1),
        reason: "the file is missing".into(),
    }
}

// nornheim: SOFT-30/AC5
#[test]
fn notice_is_worded_from_its_kind_subject_and_reason() {
    let rig = showing(playing());

    rig.shell.apply(&Change::Notice(unplayable()));

    assert_eq!(
        rig.control("Notice").accessible_value().as_deref(),
        Some("01 Track.flac cannot be played: the file is missing")
    );
}

// nornheim: SOFT-80/AC4
#[test]
fn notice_of_the_library_made_again_says_so_with_the_reason() {
    let rig = showing(playing());

    rig.shell.apply(&Change::Notice(Notice::LibraryRemade {
        moved_to: "/data/library.db.aside".into(),
        reason: "file is not a database".into(),
    }));

    assert_eq!(
        rig.control("Notice").accessible_value().as_deref(),
        Some(
            "The music library could not be read and is being made again from your files: \
             file is not a database"
        )
    );
}

// nornheim: SOFT-84/AC7
#[test]
fn notice_of_a_music_folder_that_is_not_watched_names_the_folder_and_the_reason() {
    let rig = showing(playing());

    rig.shell
        .apply(&Change::Notice(Notice::MusicFolderUnwatched {
            folder: "/music".into(),
            reason: "the limit on watched folders was reached".into(),
        }));

    assert_eq!(
        rig.control("Notice").accessible_value().as_deref(),
        Some(
            "Changes in /music are not noticed until it is scanned: the limit on watched \
             folders was reached"
        )
    );
}

// nornheim: SOFT-30/AC5
#[test]
fn following_a_notice_about_a_track_opens_the_queue() {
    let rig = showing(playing());
    rig.shell
        .window()
        .global::<ui::Shell>()
        .set_pane("files".into());
    rig.shell.apply(&Change::Notice(unplayable()));

    rig.activate("Show track");

    assert_eq!(rig.shell.window().global::<ui::Shell>().get_pane(), "queue");
}

// nornheim: SOFT-30
#[test]
fn dismissed_notice_is_taken_off_the_window() {
    let rig = showing(playing());
    rig.shell.apply(&Change::Notice(unplayable()));

    rig.activate("Dismiss");

    assert_eq!(rig.controls("Notice").len(), 0);
}

// nornheim: SOFT-30
#[test]
fn oldest_notice_makes_way_when_more_arrive_than_are_shown() {
    let rig = showing(playing());

    for _ in 0..NOTICES_SHOWN + 2 {
        rig.shell.apply(&Change::Notice(unplayable()));
    }

    assert_eq!(rig.controls("Notice").len(), NOTICES_SHOWN);
}

// Panes and the window

// nornheim: SOFT-30/AC10
#[test]
fn opening_a_pane_has_playback_core_keep_which_one() {
    let rig = showing(playing());

    rig.activate("Files");

    assert_eq!(
        rig.commands(),
        [Command::SetUiSetting {
            key: "pane".into(),
            value: "files".into(),
        }]
    );
}

// nornheim: SOFT-30/AC10
#[test]
fn window_opens_on_the_pane_it_was_closed_with() {
    let rig = empty();

    rig.shell.apply(&Change::Everything(Box::new(State {
        settings: Settings {
            ui: vec![("pane".into(), "playlists".into())],
        },
        ..State::default()
    })));

    assert_eq!(
        rig.shell.window().global::<ui::Shell>().get_pane(),
        "playlists"
    );
}

// nornheim: SOFT-30/AC10
#[test]
fn closing_the_window_has_playback_core_keep_its_size() {
    let rig = showing(playing());
    rig.shell
        .window()
        .window()
        .set_size(slint::LogicalSize::new(900.0, 600.0));

    rig.shell
        .window()
        .window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);

    assert_eq!(
        rig.commands(),
        [
            Command::SetUiSetting {
                key: "window.width".into(),
                value: "900".into(),
            },
            Command::SetUiSetting {
                key: "window.height".into(),
                value: "600".into(),
            },
        ]
    );
}

// nornheim: SOFT-30/AC1
#[test]
fn window_shows_the_saved_queue_from_the_first_state_before_any_plugin_or_tag() {
    let rig = empty();

    // The state as restored at start: a queue, nothing playing, no plugins.
    rig.shell.apply(&Change::Everything(Box::new(State {
        queue: queue(4),
        ..State::default()
    })));

    let rows = rig.shell.window().global::<ui::QueueView>().get_rows();
    let titles: Vec<String> = rows.iter().map(|row| row.title.to_string()).collect();
    assert_eq!(
        titles,
        [
            "01 Track.flac",
            "02 Track.flac",
            "03 Track.flac",
            "04 Track.flac"
        ]
    );
}
