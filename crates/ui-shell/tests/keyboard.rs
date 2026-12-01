//! Working the player from the keyboard: the shortcuts of the menu bar,
//! and moving between controls without a pointer.

mod common;

use std::time::Duration;

use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, SharedString};
use softaux_playback_core::core::Command;
use softaux_playback_core::state::{Change, EntryId, Output, PlayState, Rate, State, Transport};
use softaux_ui_shell::shell::Dialog;
use softaux_ui_shell::ui;

use common::{Rig, playing, queue, showing};

/// Presses keys together, in the order given, and lets them go.
fn press(rig: &Rig, keys: &[SharedString]) {
    let window = rig.shell.window().window();
    for key in keys {
        window.dispatch_event(WindowEvent::KeyPressed { text: key.clone() });
    }
    for key in keys.iter().rev() {
        window.dispatch_event(WindowEvent::KeyReleased { text: key.clone() });
    }
}

fn control(key: impl Into<SharedString>) -> Vec<SharedString> {
    vec![Key::Control.into(), key.into()]
}

fn control_shift(key: impl Into<SharedString>) -> Vec<SharedString> {
    vec![Key::Control.into(), Key::Shift.into(), key.into()]
}

fn alt(key: impl Into<SharedString>) -> Vec<SharedString> {
    vec![Key::Alt.into(), key.into()]
}

/// A track of four minutes playing one minute in, seekable, at half
/// volume, with the second of three entries picked in the queue.
fn mid_track() -> Rig {
    let rig = showing(State {
        transport: Transport {
            state: PlayState::Playing,
            current: Some(EntryId(1)),
            position: Duration::from_secs(60),
            duration: Some(Duration::from_secs(240)),
            seekable: true,
        },
        queue: queue(3),
        output: Output {
            volume: 0.5,
            muted: false,
        },
        ..playing()
    });
    rig.shell.window().global::<ui::QueueView>().set_selected(1);
    rig
}

// Transport

// nornheim: SOFT-35/AC1
#[test]
fn control_p_toggles_play() {
    let rig = mid_track();

    press(&rig, &control("p"));

    assert_eq!(rig.commands(), [Command::TogglePlay]);
}

// nornheim: SOFT-35/AC1
#[test]
fn control_shift_p_stops() {
    let rig = mid_track();

    press(&rig, &control_shift("P"));

    assert_eq!(rig.commands(), [Command::Stop]);
}

// nornheim: SOFT-35/AC1
#[test]
fn control_right_goes_to_the_next_track() {
    let rig = mid_track();

    press(&rig, &control(Key::RightArrow));

    assert_eq!(rig.commands(), [Command::Next]);
}

// nornheim: SOFT-35/AC1
#[test]
fn control_left_goes_to_the_previous_track() {
    let rig = mid_track();

    press(&rig, &control(Key::LeftArrow));

    assert_eq!(rig.commands(), [Command::Previous]);
}

// nornheim: SOFT-35/AC1
#[test]
fn alt_right_seeks_ten_seconds_forward() {
    let rig = mid_track();

    press(&rig, &alt(Key::RightArrow));

    assert_eq!(rig.commands(), [Command::Seek(Duration::from_secs(70))]);
}

// nornheim: SOFT-35/AC1
#[test]
fn alt_left_seeks_ten_seconds_back() {
    let rig = mid_track();

    press(&rig, &alt(Key::LeftArrow));

    assert_eq!(rig.commands(), [Command::Seek(Duration::from_secs(50))]);
}

// nornheim: SOFT-35/AC1
#[test]
fn control_up_turns_the_volume_up_a_step() {
    let rig = mid_track();

    press(&rig, &control(Key::UpArrow));

    assert_eq!(rig.commands(), [Command::SetVolume(0.55)]);
}

// nornheim: SOFT-35/AC1
#[test]
fn control_down_turns_the_volume_down_a_step() {
    let rig = mid_track();

    press(&rig, &control(Key::DownArrow));

    assert_eq!(rig.commands(), [Command::SetVolume(0.45)]);
}

/// As `mid_track`, with a stretcher installed.
fn mid_track_with_a_stretcher() -> Rig {
    let rig = mid_track();
    rig.shell.apply(&Change::Rate(Rate {
        stretcher: Some("org.example.stretch".into()),
        ..Rate::default()
    }));
    rig
}

// nornheim: SOFT-67/AC6
#[test]
fn control_shift_up_makes_the_tempo_a_step_faster() {
    let rig = mid_track_with_a_stretcher();

    press(&rig, &control_shift(Key::UpArrow));

    assert_eq!(rig.commands(), [Command::SetTempo(1.05)]);
}

// nornheim: SOFT-67/AC6
#[test]
fn control_shift_down_makes_the_tempo_a_step_slower() {
    let rig = mid_track_with_a_stretcher();

    press(&rig, &control_shift(Key::DownArrow));

    assert_eq!(rig.commands(), [Command::SetTempo(0.95)]);
}

// nornheim: SOFT-67/AC6
#[test]
fn alt_shift_up_raises_the_pitch_a_semitone() {
    let rig = mid_track_with_a_stretcher();

    press(
        &rig,
        &[Key::Alt.into(), Key::Shift.into(), Key::UpArrow.into()],
    );

    assert_eq!(rig.commands(), [Command::SetPitch(1)]);
}

// nornheim: SOFT-67/AC6
#[test]
fn alt_shift_down_lowers_the_pitch_a_semitone() {
    let rig = mid_track_with_a_stretcher();

    press(
        &rig,
        &[Key::Alt.into(), Key::Shift.into(), Key::DownArrow.into()],
    );

    assert_eq!(rig.commands(), [Command::SetPitch(-1)]);
}

// nornheim: SOFT-67/AC6
#[test]
fn control_zero_sets_tempo_and_pitch_back() {
    let rig = mid_track_with_a_stretcher();

    press(&rig, &control("0"));

    assert_eq!(rig.commands(), [Command::ResetRate]);
}

// nornheim: SOFT-67/AC6
#[test]
fn control_t_shows_the_controls_for_tempo_and_pitch() {
    let rig = mid_track_with_a_stretcher();

    press(&rig, &control("t"));

    assert_eq!(rig.controls("Reset tempo and pitch").len(), 1);
}

// nornheim: SOFT-35/AC1
#[test]
fn control_m_mutes() {
    let rig = mid_track();

    press(&rig, &control("m"));

    assert_eq!(rig.commands(), [Command::SetMuted(true)]);
}

// nornheim: SOFT-35/AC1
#[test]
fn control_h_turns_shuffle_on() {
    let rig = mid_track();

    press(&rig, &control("h"));

    assert_eq!(rig.commands(), [Command::SetShuffle(true)]);
}

// nornheim: SOFT-35/AC1
#[test]
fn control_r_moves_repeat_on_to_repeating_the_queue() {
    let rig = mid_track();

    press(&rig, &control("r"));

    assert_eq!(
        rig.commands(),
        [Command::SetRepeat(
            softaux_playback_core::state::Repeat::All
        )]
    );
}

// The queue

// nornheim: SOFT-35/AC1
#[test]
fn control_return_plays_the_entry_picked() {
    let rig = mid_track();

    press(&rig, &control(Key::Return));

    assert_eq!(rig.commands(), [Command::PlayEntry(EntryId(2))]);
}

// nornheim: SOFT-35/AC1
#[test]
fn control_delete_removes_the_entry_picked() {
    let rig = mid_track();

    press(&rig, &control(Key::Delete));

    assert_eq!(rig.commands(), [Command::Remove(vec![EntryId(2)])]);
}

// nornheim: SOFT-35/AC1
#[test]
fn alt_up_moves_the_entry_picked_one_place_up() {
    let rig = mid_track();

    press(&rig, &alt(Key::UpArrow));

    assert_eq!(
        rig.commands(),
        [Command::Move {
            entry: EntryId(2),
            to: 0
        }]
    );
}

// nornheim: SOFT-35/AC1
#[test]
fn control_shift_delete_clears_the_queue() {
    let rig = mid_track();

    press(&rig, &control_shift(Key::Delete));

    assert_eq!(rig.commands(), [Command::Clear]);
}

// Files, plugins and views

// nornheim: SOFT-35/AC1
#[test]
fn control_o_asks_for_files_to_play() {
    let rig = mid_track();

    press(&rig, &control("o"));

    assert!(
        matches!(rig.dialogs.borrow().as_slice(), [Dialog::OpenFiles { .. }]),
        "the dialogs asked for: {:?}",
        rig.dialogs.borrow()
    );
}

// nornheim: SOFT-35/AC1
#[test]
fn control_i_asks_for_a_plugin_package_to_install() {
    let rig = mid_track();

    press(&rig, &control("i"));

    assert_eq!(*rig.dialogs.borrow(), [Dialog::OpenPlugin]);
}

// nornheim: SOFT-35/AC1
#[test]
fn control_and_a_digit_opens_the_view_with_that_number() {
    let rig = mid_track();

    press(&rig, &control("4"));

    assert_eq!(rig.shell.window().global::<ui::Shell>().get_pane(), "chain");
}

// nornheim: SOFT-35/AC1
#[test]
fn control_comma_opens_the_settings() {
    let rig = mid_track();

    press(&rig, &control(","));

    assert_eq!(
        rig.shell.window().global::<ui::Shell>().get_pane(),
        "settings"
    );
}

// nornheim: SOFT-35/AC1
#[test]
fn control_shift_v_moves_the_visualization_into_its_own_window() {
    let rig = mid_track();

    press(&rig, &control_shift("V"));

    assert!(rig.shell.has_visualization_window());
}

// Without a pointer

// nornheim: SOFT-35/AC1
#[test]
fn tab_reaches_the_first_button_of_the_window_and_return_presses_it() {
    let rig = mid_track();
    rig.shell
        .window()
        .global::<ui::Shell>()
        .set_pane("settings".into());

    press(&rig, &[Key::Tab.into()]);
    press(&rig, &[Key::Return.into()]);

    assert_eq!(rig.shell.window().global::<ui::Shell>().get_pane(), "queue");
}

// nornheim: SOFT-35/AC1
#[test]
fn second_tab_reaches_the_button_after_it() {
    let rig = mid_track();

    press(&rig, &[Key::Tab.into()]);
    press(&rig, &[Key::Tab.into()]);
    press(&rig, &[Key::Return.into()]);

    assert_eq!(rig.shell.window().global::<ui::Shell>().get_pane(), "files");
}
