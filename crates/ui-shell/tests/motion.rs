//! How things move: presses, the list of a dropdown, rows that arrive and
//! progress, and how each stands still when less motion is asked for.

mod common;

use std::time::Duration;

use i_slint_backend_testing::{AccessibleRole, ElementHandle, mock_elapsed_time};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};
use softaux_playback_core::core::Command;
use softaux_playback_core::state::{Settings, State};
use softaux_ui_shell::ui;

use common::{Rig, empty, playing, queue, showing};

/// Longer than anything takes to settle.
const SETTLED: Duration = Duration::from_millis(1000);

/// A shell that shows the controls page, in a window that holds all of it.
fn controls_page() -> Rig {
    let rig = empty();
    rig.shell.show_controls_page();
    rig.shell
        .window()
        .window()
        .set_size(slint::PhysicalSize::new(2400, 2000));
    rig.shell.window().show().unwrap();
    rig
}

/// A shell showing a queue of three in an open window.
fn with_queue() -> Rig {
    let rig = showing(State {
        queue: queue(3),
        ..State::default()
    });
    rig.shell
        .window()
        .window()
        .set_size(slint::PhysicalSize::new(1400, 900));
    rig.shell.window().show().unwrap();
    rig
}

fn ask_for_less_motion(rig: &Rig) {
    rig.shell.window().global::<ui::Tokens>().set_still(true);
}

fn middle(control: &ElementHandle) -> LogicalPosition {
    let (at, size) = (control.absolute_position(), control.size());
    LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0)
}

fn press(rig: &Rig, control: &ElementHandle) {
    let window = rig.shell.window().window();
    window.dispatch_event(WindowEvent::PointerMoved {
        position: middle(control),
    });
    window.dispatch_event(WindowEvent::PointerPressed {
        position: middle(control),
        button: PointerEventButton::Left,
    });
}

fn let_go(rig: &Rig, control: &ElementHandle) {
    rig.shell
        .window()
        .window()
        .dispatch_event(WindowEvent::PointerReleased {
            position: middle(control),
            button: PointerEventButton::Left,
        });
}

/// The first "Add files" button of the controls page, and how far below
/// it its face is drawn.
fn first_button(rig: &Rig) -> ElementHandle {
    rig.controls("Add files").remove(0)
}

fn face_below(rig: &Rig, button: &ElementHandle) -> f32 {
    let at = button.absolute_position();
    let face = ElementHandle::find_by_element_id(rig.shell.window(), "Button::face")
        .find(|face| {
            let face = face.absolute_position();
            face.x == at.x && (face.y - at.y).abs() < 8.0
        })
        .expect("the button has a face");
    face.absolute_position().y - at.y
}

/// How far below its place what is in each row of the queue is drawn.
fn rows_below(rig: &Rig) -> Vec<f32> {
    let rows: Vec<ElementHandle> =
        ElementHandle::find_by_element_id(rig.shell.window(), "QueuePane::line").collect();
    ElementHandle::find_by_element_id(rig.shell.window(), "Arriving::content")
        .zip(rows)
        .map(|(content, row)| content.absolute_position().y - row.absolute_position().y)
        .collect()
}

/// Where the first choice of the open dropdown's list is, down the list.
fn first_choice_at(rig: &Rig) -> f32 {
    ElementHandle::find_by_element_id(rig.shell.window(), "Dropdown::choice-row")
        .next()
        .expect("the open list has rows")
        .absolute_position()
        .y
}

fn open_dropdown(rig: &Rig) {
    let dropdown = rig
        .controls("Normalization")
        .into_iter()
        .find(|control| control.accessible_role() == Some(AccessibleRole::Combobox))
        .expect("the page has the dropdown");
    press(rig, &dropdown);
    let_go(rig, &dropdown);
}

// nornheim: SOFT-145/AC1
#[test]
fn button_let_go_has_its_face_back_where_it_rests_under_the_pointer() {
    let rig = controls_page();
    let button = first_button(&rig);
    press(&rig, &button);
    mock_elapsed_time(SETTLED);

    let_go(&rig, &button);
    mock_elapsed_time(SETTLED);

    // The pointer is still on it, so it rests one pixel up.
    assert_eq!(face_below(&rig, &button), -1.0);
}

// nornheim: SOFT-145/AC1
#[test]
fn button_just_pressed_is_still_on_its_way_down() {
    let rig = controls_page();
    let button = first_button(&rig);
    rig.shell
        .window()
        .window()
        .dispatch_event(WindowEvent::PointerMoved {
            position: middle(&button),
        });
    mock_elapsed_time(SETTLED);
    // The face is looked at where it rests, as a frame drawn would.
    face_below(&rig, &button);

    press(&rig, &button);
    face_below(&rig, &button);
    mock_elapsed_time(Duration::from_millis(30));

    let below = face_below(&rig, &button);
    assert!(
        below > -1.0 && below < 2.0,
        "30 ms into a press of 120 ms the face is {below} px below the button"
    );
}

// nornheim: SOFT-145/AC2
#[test]
fn dropdown_list_just_opened_is_eight_pixels_above_its_place() {
    let rig = controls_page();

    open_dropdown(&rig);

    // At rest the first choice is four pixels down the list; it starts
    // eight above that.
    assert_eq!(first_choice_at(&rig), -4.0);
}

// nornheim: SOFT-145/AC2
#[test]
fn dropdown_list_is_in_its_place_once_it_has_dropped() {
    let rig = controls_page();

    open_dropdown(&rig);
    mock_elapsed_time(SETTLED);

    assert_eq!(first_choice_at(&rig), 4.0);
}

// nornheim: SOFT-145/AC3
#[test]
fn rows_of_a_new_list_start_below_their_places() {
    let rig = with_queue();

    assert_eq!(rows_below(&rig), [8.0, 8.0, 8.0]);
}

// nornheim: SOFT-145/AC3
#[test]
fn row_of_a_new_list_arrives_after_the_row_above_it() {
    let rig = with_queue();
    rows_below(&rig);
    // A frame, after which the rows are told to move.
    mock_elapsed_time(Duration::from_millis(16));
    rows_below(&rig);

    // The first row takes 220 ms; the third starts 60 ms after it.
    mock_elapsed_time(Duration::from_millis(240));

    let below = rows_below(&rig);
    assert!(
        below[0] == 0.0 && below[2] > 0.0,
        "240 ms in, the rows are {below:?} px below their places"
    );
}

// nornheim: SOFT-145/AC3
#[test]
fn rows_of_a_new_list_are_in_their_places_once_arrived() {
    let rig = with_queue();
    rows_below(&rig);
    // A frame, after which the rows are told to move.
    mock_elapsed_time(Duration::from_millis(16));
    rows_below(&rig);

    mock_elapsed_time(SETTLED);

    assert_eq!(rows_below(&rig), [0.0, 0.0, 0.0]);
}

/// Where the sheen of the page's progress bar is, across the bar.
fn sheen_at(rig: &Rig) -> f32 {
    ElementHandle::find_by_element_id(rig.shell.window(), "Progress::sheen")
        .next()
        .expect("progress under way has a sheen")
        .absolute_position()
        .x
}

// nornheim: SOFT-145/AC4
#[test]
fn sheen_of_progress_under_way_is_back_where_it_was_after_2400_ms() {
    let rig = controls_page();
    let before = sheen_at(&rig);

    mock_elapsed_time(Duration::from_millis(2400));

    assert_eq!(sheen_at(&rig), before);
}

// nornheim: SOFT-145/AC4
#[test]
fn sheen_of_progress_under_way_has_moved_on_after_600_ms() {
    let rig = controls_page();
    let before = sheen_at(&rig);

    mock_elapsed_time(Duration::from_millis(600));

    assert!(
        sheen_at(&rig) != before,
        "the sheen is at {before} before and after"
    );
}

// nornheim: SOFT-145/AC5
#[test]
fn button_pressed_with_less_motion_is_down_at_once() {
    let rig = controls_page();
    ask_for_less_motion(&rig);
    let button = first_button(&rig);

    press(&rig, &button);

    assert_eq!(face_below(&rig, &button), 2.0);
}

// nornheim: SOFT-145/AC5
#[test]
fn dropdown_list_opened_with_less_motion_is_in_its_place_at_once() {
    let rig = controls_page();
    ask_for_less_motion(&rig);

    open_dropdown(&rig);

    assert_eq!(first_choice_at(&rig), 4.0);
}

// nornheim: SOFT-145/AC5
#[test]
fn rows_of_a_new_list_with_less_motion_are_in_their_places_at_once() {
    let rig = showing(State {
        queue: queue(3),
        settings: Settings {
            ui: vec![("motion".into(), "reduced".into())],
        },
        ..State::default()
    });
    rig.shell
        .window()
        .window()
        .set_size(slint::PhysicalSize::new(1400, 900));
    rig.shell.window().show().unwrap();

    assert_eq!(rows_below(&rig), [0.0, 0.0, 0.0]);
}

// nornheim: SOFT-145/AC5
#[test]
fn every_duration_but_the_loop_is_nothing_with_less_motion() {
    let rig = empty();
    let tokens = rig.shell.window().global::<ui::Tokens>();

    tokens.set_still(true);

    assert_eq!(
        [
            tokens.get_dur_fast(),
            tokens.get_dur_base(),
            tokens.get_dur_slow(),
            tokens.get_dur_draw(),
            tokens.get_stagger()
        ],
        [0; 5]
    );
}

// nornheim: SOFT-145/AC6
#[test]
fn reduce_motion_switched_on_has_playback_core_keep_it() {
    let rig = showing(playing());

    rig.shell
        .window()
        .global::<ui::SettingsView>()
        .invoke_set_less_motion(true);

    assert_eq!(
        rig.commands(),
        [Command::SetUiSetting {
            key: "motion".into(),
            value: "reduced".into(),
        }]
    );
}

// nornheim: SOFT-145/AC6
#[test]
fn window_shown_with_reduced_motion_kept_asks_for_less_motion() {
    let rig = showing(State {
        settings: Settings {
            ui: vec![("motion".into(), "reduced".into())],
        },
        ..playing()
    });
    rig.shell.window().show().unwrap();

    assert!(rig.shell.window().global::<ui::Tokens>().get_still());
}

// nornheim: SOFT-145/AC3
#[test]
fn row_that_scrolls_into_view_of_a_settled_list_is_in_its_place_at_once() {
    let rig = showing(State {
        queue: queue(200),
        ..State::default()
    });
    let window = rig.shell.window().window();
    window.set_size(slint::PhysicalSize::new(1400, 900));
    rig.shell.window().show().unwrap();
    rows_below(&rig);
    mock_elapsed_time(SETTLED);
    let first = rig.control("Queue");

    // The wheel is turned over the list, far enough to bring rows in that
    // were not made before.
    let rows: Vec<ElementHandle> =
        ElementHandle::find_by_element_id(rig.shell.window(), "QueuePane::line").collect();
    window.dispatch_event(WindowEvent::PointerScrolled {
        position: middle(&rows[0]),
        delta_x: 0.0,
        delta_y: -3000.0,
    });
    drop(first);

    let below = rows_below(&rig);
    assert!(
        !below.is_empty() && below.iter().all(|below| *below == 0.0),
        "the rows scrolled to are {below:?} px below their places"
    );
}

/// Where the light that crosses the button is, across the button, in
/// button widths: its left edge against the button's.
fn glint_at(rig: &Rig, button: &ElementHandle) -> f32 {
    let (at, width) = (button.absolute_position(), button.size().width);
    let glint = ElementHandle::find_by_element_type_name(rig.shell.window(), "Glint")
        .find(|glint| {
            (glint.absolute_position().y - at.y).abs() < 8.0 && glint.size().width == width
        })
        .expect("the button has its light");
    (glint.absolute_position().x - at.x) / width
}

/// Puts the pointer on a control.
fn point_at(rig: &Rig, control: &ElementHandle) {
    rig.shell
        .window()
        .window()
        .dispatch_event(WindowEvent::PointerMoved {
            position: middle(control),
        });
}

// nornheim: SOFT-145/AC1
#[test]
fn light_of_a_button_at_rest_waits_to_the_left_of_it() {
    let rig = controls_page();
    let button = first_button(&rig);

    assert!((glint_at(&rig, &button) + 0.9).abs() < 0.01);
}

// nornheim: SOFT-145/AC1
#[test]
fn light_of_a_button_has_crossed_it_once_the_pointer_has_come_onto_it() {
    let rig = controls_page();
    let button = first_button(&rig);
    glint_at(&rig, &button);

    point_at(&rig, &button);
    glint_at(&rig, &button);
    mock_elapsed_time(SETTLED);

    assert!((glint_at(&rig, &button) - 0.9).abs() < 0.01);
}

// nornheim: SOFT-145/AC1
#[test]
fn light_of_a_button_is_on_its_way_across_soon_after_the_pointer_comes_onto_it() {
    let rig = controls_page();
    let button = first_button(&rig);
    glint_at(&rig, &button);

    point_at(&rig, &button);
    glint_at(&rig, &button);
    mock_elapsed_time(Duration::from_millis(100));

    let at = glint_at(&rig, &button);
    assert!(
        at > -0.9 && at < 0.9,
        "100 ms into 480 ms the light is {at} button widths from the button's left edge"
    );
}

// nornheim: SOFT-145/AC5
#[test]
fn light_of_a_button_with_less_motion_is_across_at_once() {
    let rig = controls_page();
    ask_for_less_motion(&rig);
    let button = first_button(&rig);
    glint_at(&rig, &button);

    point_at(&rig, &button);

    assert!((glint_at(&rig, &button) - 0.9).abs() < 0.01);
}
