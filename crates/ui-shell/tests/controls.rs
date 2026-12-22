//! The controls the player draws itself, on the page that shows them all.

mod common;

use std::time::Duration;

use i_slint_backend_testing::AccessibleRole;
use i_slint_backend_testing::ElementHandle;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, SharedString};

use common::{Rig, empty};

/// Longer than a press or a hover takes to be shown.
const SETTLED: Duration = Duration::from_millis(500);

/// A shell that shows the controls page, in a window large enough to hold
/// all of it: what is scrolled out of view is not there to be found.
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

/// Presses a key and lets it go.
fn key(rig: &Rig, key: impl Into<SharedString>) {
    let text: SharedString = key.into();
    let window = rig.shell.window().window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

/// Presses the pointer on the middle of a control and lets it go.
fn click(rig: &Rig, control: &ElementHandle) {
    let window = rig.shell.window().window();
    for event in [
        WindowEvent::PointerMoved {
            position: middle(control),
        },
        WindowEvent::PointerPressed {
            position: middle(control),
            button: PointerEventButton::Left,
        },
        WindowEvent::PointerReleased {
            position: middle(control),
            button: PointerEventButton::Left,
        },
    ] {
        window.dispatch_event(event);
    }
}

/// The one control of the page with this name and role.
fn one(rig: &Rig, label: &str, role: AccessibleRole) -> ElementHandle {
    let mut found: Vec<ElementHandle> = rig
        .controls(label)
        .into_iter()
        .filter(|control| control.accessible_role() == Some(role))
        .collect();
    assert_eq!(found.len(), 1, "controls named {label} with role {role:?}");
    found.remove(0)
}

/// What the page says its buttons have been pressed.
fn presses(rig: &Rig) -> Vec<String> {
    ["Pressed 0 times", "Pressed 1 times", "Pressed 2 times"]
        .into_iter()
        .filter(|count| !rig.controls(count).is_empty())
        .map(str::to_owned)
        .collect()
}

// nornheim: SOFT-142/AC2
#[test]
fn button_with_the_keyboard_has_a_ring_two_pixels_wide_two_pixels_off_it() {
    let rig = controls_page();
    // The first control the keyboard comes to is the button for the theme.
    key(&rig, Key::Tab);
    let button = one(&rig, "Use the ice theme", AccessibleRole::Button);

    let ring = ElementHandle::find_by_element_id(rig.shell.window(), "Button::ring")
        .next()
        .expect("the button with the keyboard has a ring");

    // The ring is around the face and the lip under it, which is 3 px.
    let (around, inside) = (ring.size(), button.size());
    assert_eq!(
        (around.width, around.height),
        (inside.width + 8.0, inside.height + 3.0 + 8.0)
    );
}

// nornheim: SOFT-142/AC3
#[test]
fn button_with_the_keyboard_reports_one_press_for_space() {
    let rig = controls_page();
    // The second control the keyboard comes to is "Add files".
    key(&rig, Key::Tab);
    key(&rig, Key::Tab);

    key(&rig, " ");

    assert_eq!(presses(&rig), ["Pressed 1 times"]);
}

// nornheim: SOFT-142/AC3
#[test]
fn button_with_the_keyboard_reports_one_press_for_enter() {
    let rig = controls_page();
    key(&rig, Key::Tab);
    key(&rig, Key::Tab);

    key(&rig, Key::Return);

    assert_eq!(presses(&rig), ["Pressed 1 times"]);
}

// nornheim: SOFT-142/AC6
#[test]
fn button_that_stays_down_is_reported_as_checked() {
    let rig = controls_page();

    let shuffle = one(&rig, "Shuffle queue", AccessibleRole::Button);

    assert_eq!(shuffle.accessible_checked(), Some(true));
}

// nornheim: SOFT-142/AC4
#[test]
fn slider_pressed_in_its_middle_reports_half_its_range() {
    let rig = controls_page();
    let slider = one(&rig, "Level", AccessibleRole::Slider);

    click(&rig, &slider);

    assert_eq!(slider.accessible_value().as_deref(), Some("50 %"));
}

// nornheim: SOFT-142/AC4
#[test]
fn slider_with_the_keyboard_goes_one_step_up_for_the_right_arrow() {
    let rig = controls_page();
    let slider = one(&rig, "Level", AccessibleRole::Slider);
    // Pressing it gives it the keyboard, and sets it to 50 %.
    click(&rig, &slider);

    key(&rig, Key::RightArrow);

    assert_eq!(slider.accessible_value().as_deref(), Some("55 %"));
}

// nornheim: SOFT-142/AC6
#[test]
fn slider_reports_its_range_and_its_step() {
    let rig = controls_page();

    let slider = one(&rig, "Level", AccessibleRole::Slider);

    assert_eq!(
        (
            slider.accessible_value_minimum(),
            slider.accessible_value_maximum(),
            slider.accessible_value_step()
        ),
        (Some(0.0), Some(1.0), Some(0.05))
    );
}

// nornheim: SOFT-142/AC6
#[test]
fn checkbox_pressed_is_reported_as_no_longer_checked() {
    let rig = controls_page();
    let checkbox = one(&rig, "Play without gaps", AccessibleRole::Checkbox);

    click(&rig, &checkbox);

    assert_eq!(checkbox.accessible_checked(), Some(false));
}

// nornheim: SOFT-142/AC6
#[test]
fn switch_pressed_is_reported_as_on() {
    let rig = controls_page();
    let switch = one(&rig, "Normalize volume", AccessibleRole::Switch);

    click(&rig, &switch);

    assert_eq!(switch.accessible_checked(), Some(true));
}

// nornheim: SOFT-142/AC5
#[test]
fn row_pressed_is_reported_as_the_one_selected() {
    let rig = controls_page();
    let row = one(&rig, "So What", AccessibleRole::ListItem);

    click(&rig, &row);

    assert_eq!(row.accessible_item_selected(), Some(true));
}

// nornheim: SOFT-142/AC5
#[test]
fn selected_row_carries_a_check_inside_it() {
    let rig = controls_page();
    let row = one(&rig, "So What", AccessibleRole::ListItem);
    click(&rig, &row);

    let checks: Vec<f32> = ElementHandle::find_by_element_id(rig.shell.window(), "Row::check")
        .map(|check| check.absolute_position().y)
        .collect();

    // One row is selected, so there is one check, and it is in that row:
    // a symbol of 20 px in the middle of the row's height.
    let (top, height) = (row.absolute_position().y, row.size().height);
    assert_eq!(checks, [top + (height - 20.0) / 2.0]);
}

// nornheim: SOFT-142/AC6
#[test]
fn progress_reports_how_much_is_done_in_per_cent() {
    let rig = controls_page();

    let progress = one(
        &rig,
        "Scanning music folders",
        AccessibleRole::ProgressIndicator,
    );

    assert_eq!(progress.accessible_value().as_deref(), Some("60 %"));
}

// nornheim: SOFT-142
#[test]
fn text_field_typed_into_holds_what_was_typed() {
    let rig = controls_page();
    let field = one(&rig, "Search library", AccessibleRole::TextInput);
    click(&rig, &field);

    for letter in ["m", "i", "l", "e", "s"] {
        key(&rig, letter);
    }

    assert_eq!(field.accessible_value().as_deref(), Some("miles"));
}

// nornheim: SOFT-142/AC6
#[test]
fn empty_text_field_reports_its_placeholder() {
    let rig = controls_page();

    let field = one(&rig, "Search library", AccessibleRole::TextInput);

    assert_eq!(
        field.accessible_placeholder_text().as_deref(),
        Some("Search the library")
    );
}

/// The dropdown of the page that can be used.
fn dropdown(rig: &Rig) -> ElementHandle {
    one(rig, "Normalization", AccessibleRole::Combobox)
}

/// The dropdown, with the keyboard on it.
fn dropdown_with_the_keyboard(rig: &Rig) -> ElementHandle {
    let dropdown = dropdown(rig);
    click(rig, &dropdown);
    key(rig, Key::Escape);
    dropdown
}

/// Waits for an open list to have dropped into its place: a frame in
/// which it is drawn where it starts from, and then the drop.
fn let_the_list_drop(rig: &Rig) {
    choice_rows(rig);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
    choice_rows(rig);
    i_slint_backend_testing::mock_elapsed_time(SETTLED);
}

/// The rows of the open list.
fn choice_rows(rig: &Rig) -> Vec<ElementHandle> {
    ElementHandle::find_by_element_id(rig.shell.window(), "Dropdown::choice-row").collect()
}

/// The choices of the open list that are in view, as they are called. A
/// row says where it is within the list that floats: the list shows eight
/// rows of 36 pixels, four pixels inside its edge.
fn choices_in_view(rig: &Rig) -> Vec<String> {
    let_the_list_drop(rig);
    choice_rows(rig)
        .into_iter()
        .filter(|row| (4.0..4.0 + 8.0 * 36.0).contains(&row.absolute_position().y))
        .filter_map(|row| row.accessible_label())
        .map(|label| label.to_string())
        .collect()
}

/// Presses the choice of this name in the open list of `dropdown`. The
/// list floats under the dropdown: under its lip of three pixels and a gap
/// of four. A row says where it is within the list, so the press is made
/// that far from the list's corner.
fn press_choice(rig: &Rig, dropdown: &ElementHandle, name: &str) {
    let_the_list_drop(rig);
    let row = choice_rows(rig)
        .into_iter()
        .find(|row| row.accessible_label().as_deref() == Some(name))
        .expect("the list has the choice");
    let (corner, size) = (dropdown.absolute_position(), dropdown.size());
    let (at, row_size) = (row.absolute_position(), row.size());
    let position = LogicalPosition::new(
        corner.x + at.x + row_size.width / 2.0,
        corner.y + size.height + 7.0 + at.y + row_size.height / 2.0,
    );
    let window = rig.shell.window().window();
    for event in [
        WindowEvent::PointerMoved { position },
        WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        },
        WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        },
    ] {
        window.dispatch_event(event);
    }
}

/// The choice of the open list that is marked as the current one.
fn choice_marked(rig: &Rig) -> Vec<String> {
    choice_rows(rig)
        .into_iter()
        .filter(|row| row.accessible_item_selected() == Some(true))
        .filter_map(|row| row.accessible_label())
        .map(|label| label.to_string())
        .collect()
}

// nornheim: SOFT-150/AC7
#[test]
fn dropdown_reports_the_choice_it_is_given_as_its_value() {
    let rig = controls_page();

    assert_eq!(
        dropdown(&rig).accessible_value().as_deref(),
        Some("Per track")
    );
}

// nornheim: SOFT-150/AC7
#[test]
fn dropdown_at_rest_is_reported_as_closed() {
    let rig = controls_page();

    assert_eq!(dropdown(&rig).accessible_expanded(), Some(false));
}

// nornheim: SOFT-150/AC2
#[test]
fn dropdown_pressed_is_reported_as_open() {
    let rig = controls_page();
    let dropdown = dropdown(&rig);

    click(&rig, &dropdown);

    assert_eq!(dropdown.accessible_expanded(), Some(true));
}

// nornheim: SOFT-150/AC2
#[test]
fn dropdown_with_the_keyboard_opens_for_space() {
    let rig = controls_page();
    let dropdown = dropdown_with_the_keyboard(&rig);

    key(&rig, " ");

    assert_eq!(dropdown.accessible_expanded(), Some(true));
}

// nornheim: SOFT-150/AC2
#[test]
fn dropdown_with_the_keyboard_opens_for_enter() {
    let rig = controls_page();
    let dropdown = dropdown_with_the_keyboard(&rig);

    key(&rig, Key::Return);

    assert_eq!(dropdown.accessible_expanded(), Some(true));
}

// nornheim: SOFT-150/AC2
#[test]
fn open_dropdown_marks_the_current_choice_in_its_list() {
    let rig = controls_page();

    click(&rig, &dropdown(&rig));

    assert_eq!(choice_marked(&rig), ["Per track"]);
}

// nornheim: SOFT-150/AC3
#[test]
fn open_dropdown_picks_the_next_choice_for_down_arrow_and_enter() {
    let rig = controls_page();
    let dropdown = dropdown(&rig);
    click(&rig, &dropdown);

    key(&rig, Key::DownArrow);
    key(&rig, Key::Return);

    assert_eq!(dropdown.accessible_value().as_deref(), Some("Per album"));
}

// nornheim: SOFT-150/AC3
#[test]
fn open_dropdown_picks_the_choice_before_for_up_arrow_and_enter() {
    let rig = controls_page();
    let dropdown = dropdown(&rig);
    click(&rig, &dropdown);

    key(&rig, Key::UpArrow);
    key(&rig, Key::Return);

    assert_eq!(dropdown.accessible_value().as_deref(), Some("Off"));
}

// nornheim: SOFT-150/AC3
#[test]
fn open_dropdown_closed_with_escape_keeps_the_choice_it_had() {
    let rig = controls_page();
    let dropdown = dropdown(&rig);
    click(&rig, &dropdown);

    key(&rig, Key::DownArrow);
    key(&rig, Key::Escape);

    assert_eq!(
        (
            dropdown.accessible_expanded(),
            dropdown.accessible_value().as_deref()
        ),
        (Some(false), Some("Per track"))
    );
}

// nornheim: SOFT-150/AC4
#[test]
fn choice_pressed_in_the_list_under_a_dropdown_becomes_its_value() {
    let rig = controls_page();
    let dropdown = dropdown(&rig);
    click(&rig, &dropdown);

    press_choice(&rig, &dropdown, "Speech");

    assert_eq!(dropdown.accessible_value().as_deref(), Some("Speech"));
}

// nornheim: SOFT-150/AC4
#[test]
fn dropdown_is_reported_as_closed_once_a_choice_is_pressed() {
    let rig = controls_page();
    let dropdown = dropdown(&rig);
    click(&rig, &dropdown);

    press_choice(&rig, &dropdown, "Speech");

    assert_eq!(dropdown.accessible_expanded(), Some(false));
}

// nornheim: SOFT-150/AC5
#[test]
fn open_dropdown_closed_by_a_press_outside_keeps_the_choice_it_had() {
    let rig = controls_page();
    let dropdown = dropdown(&rig);
    click(&rig, &dropdown);

    click(&rig, &rig.control("Controls"));

    assert_eq!(
        (
            dropdown.accessible_expanded(),
            dropdown.accessible_value().as_deref()
        ),
        (Some(false), Some("Per track"))
    );
}

// nornheim: SOFT-150/AC6
#[test]
fn open_dropdown_of_ten_choices_has_eight_in_view() {
    let rig = controls_page();

    click(&rig, &dropdown(&rig));

    assert_eq!(
        choices_in_view(&rig),
        [
            "Off",
            "Per track",
            "Per album",
            "Quiet hours",
            "Speech",
            "Loud",
            "Reference",
            "Night"
        ]
    );
}

// nornheim: SOFT-150/AC6
#[test]
fn open_dropdown_scrolls_to_the_last_choice_for_the_end_key() {
    let rig = controls_page();
    click(&rig, &dropdown(&rig));

    key(&rig, Key::End);

    assert_eq!(
        choices_in_view(&rig),
        [
            "Per album",
            "Quiet hours",
            "Speech",
            "Loud",
            "Reference",
            "Night",
            "Car",
            "Headphones"
        ]
    );
}

// nornheim: SOFT-150/AC1
#[test]
fn dropdown_that_is_switched_off_is_reported_as_not_enabled() {
    let rig = controls_page();

    let off = one(
        &rig,
        "Normalization, switched off",
        AccessibleRole::Combobox,
    );

    assert_eq!(off.accessible_enabled(), Some(false));
}

// nornheim: SOFT-151/AC7
#[test]
fn controls_page_shows_each_of_the_sixteen_symbols_with_its_name() {
    let rig = controls_page();

    let names: Vec<String> = [
        "check",
        "close",
        "plus",
        "down",
        "folder",
        "play",
        "pause",
        "stop",
        "next",
        "previous",
        "shuffle",
        "repeat",
        "repeat-once",
        "repeat-off",
        "volume",
        "volume-off",
    ]
    .into_iter()
    .filter(|name| rig.controls(&format!("Symbol {name}")).len() == 1)
    .map(str::to_owned)
    .collect();

    assert_eq!(names.len(), 16, "the symbols shown are {names:?}");
}
