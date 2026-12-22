//! The controls the player draws itself, on the page that shows them all.

mod common;

use std::time::Duration;

use i_slint_backend_testing::ElementHandle;
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};

use common::{Rig, empty};

/// Longer than a press or a hover takes to be shown.
const SETTLED: Duration = Duration::from_millis(500);

/// A shell that shows the controls page.
fn controls_page() -> Rig {
    let rig = empty();
    rig.shell.show_controls_page();
    rig.shell.window().show().unwrap();
    rig
}

/// The first "Add files" button of the page, and its face: the face that
/// is drawn over it, of all the faces on the page.
fn first_button(rig: &Rig) -> (ElementHandle, ElementHandle) {
    let button = rig.controls("Add files").remove(0);
    let at = button.absolute_position();
    let face = ElementHandle::find_by_element_id(rig.shell.window(), "Button::face")
        .find(|face| {
            let face = face.absolute_position();
            face.x == at.x && (face.y - at.y).abs() < 8.0
        })
        .expect("the button has a face");
    (button, face)
}

/// The middle of a control.
fn middle(control: &ElementHandle) -> LogicalPosition {
    let (at, size) = (control.absolute_position(), control.size());
    LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0)
}

/// How far below where the button is its face is drawn, in pixels.
fn face_below(button: &ElementHandle, face: &ElementHandle) -> f32 {
    face.absolute_position().y - button.absolute_position().y
}

// nornheim: SOFT-141/AC5
#[test]
fn controls_page_shown_has_the_page_in_the_window() {
    let rig = controls_page();

    let titles: Vec<String> = rig
        .controls("Controls")
        .iter()
        .filter_map(|title| title.accessible_label().map(Into::into))
        .collect();

    assert_eq!(titles, ["Controls"]);
}

// nornheim: SOFT-141/AC3
#[test]
fn button_at_rest_has_its_face_where_the_button_is() {
    let rig = controls_page();
    let (button, face) = first_button(&rig);

    i_slint_backend_testing::mock_elapsed_time(SETTLED);

    assert_eq!(face_below(&button, &face), 0.0);
}

// nornheim: SOFT-141/AC3
#[test]
fn button_under_the_pointer_has_its_face_one_pixel_higher() {
    let rig = controls_page();
    let (button, face) = first_button(&rig);

    rig.shell
        .window()
        .window()
        .dispatch_event(WindowEvent::PointerMoved {
            position: middle(&button),
        });
    i_slint_backend_testing::mock_elapsed_time(SETTLED);

    assert_eq!(face_below(&button, &face), -1.0);
}

// nornheim: SOFT-141/AC3
#[test]
fn button_held_down_has_its_face_two_pixels_lower() {
    let rig = controls_page();
    let (button, face) = first_button(&rig);

    let window = rig.shell.window().window();
    window.dispatch_event(WindowEvent::PointerMoved {
        position: middle(&button),
    });
    window.dispatch_event(WindowEvent::PointerPressed {
        position: middle(&button),
        button: PointerEventButton::Left,
    });
    i_slint_backend_testing::mock_elapsed_time(SETTLED);

    assert_eq!(face_below(&button, &face), 2.0);
}

// nornheim: SOFT-141/AC3
#[test]
fn button_pressed_and_let_go_reports_one_press() {
    let rig = controls_page();
    let (button, _) = first_button(&rig);

    let window = rig.shell.window().window();
    for event in [
        WindowEvent::PointerMoved {
            position: middle(&button),
        },
        WindowEvent::PointerPressed {
            position: middle(&button),
            button: PointerEventButton::Left,
        },
        WindowEvent::PointerReleased {
            position: middle(&button),
            button: PointerEventButton::Left,
        },
    ] {
        window.dispatch_event(event);
    }

    // The page counts the presses of its buttons and says how many.
    let counts: Vec<String> = rig
        .controls("Pressed 1 times")
        .iter()
        .filter_map(|count| count.accessible_label().map(Into::into))
        .collect();
    assert_eq!(counts, ["Pressed 1 times"]);
}
