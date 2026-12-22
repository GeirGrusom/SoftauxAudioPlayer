//! How the window, the transport bar and the lists are drawn: which of the
//! design's parts each is made of.

mod common;

use std::sync::Arc;
use std::time::Duration;

use i_slint_backend_testing::ElementHandle;
use slint::ComponentHandle;
use softaux_library::metadata::TrackMetadata;
use softaux_library::service::LibraryEvent;
use softaux_playback_core::state::State;

use common::{Rig, playing, queue, showing, track};

/// A shell showing `state` in a window that is open, so that what it draws
/// is there to be found.
fn shown(state: State) -> Rig {
    let rig = showing(state);
    rig.shell
        .window()
        .window()
        .set_size(slint::PhysicalSize::new(1400, 900));
    rig.shell.window().show().unwrap();
    rig
}

/// What the elements of this type in the window are called, in the order
/// they are drawn.
fn named(rig: &Rig, type_name: &str) -> Vec<String> {
    ElementHandle::find_by_element_type_name(rig.shell.window(), type_name)
        .filter_map(|element| element.accessible_label())
        .map(|label| label.to_string())
        .collect()
}

/// Tags for the first track of the queue: three minutes and seven seconds
/// of it.
fn tags() -> LibraryEvent {
    LibraryEvent::Metadata {
        ticket: 0,
        track: track(1),
        result: Ok(Arc::new(TrackMetadata {
            title: Some("So What".into()),
            artist: Some("Miles Davis".into()),
            duration: Some(Duration::from_secs(187)),
            format_name: "FLAC".into(),
            sample_rate: 44_100,
            ..TrackMetadata::default()
        })),
    }
}

// nornheim: SOFT-143/AC1
#[test]
fn window_has_a_surface_panel_each_for_the_pane_list_the_pane_and_the_transport() {
    let rig = shown(playing());

    let panels =
        ElementHandle::find_by_element_type_name(rig.shell.window(), "SurfacePanel").count();

    assert_eq!(panels, 3);
}

// nornheim: SOFT-143/AC2
#[test]
fn transport_bar_has_play_as_its_one_primary_button() {
    let rig = shown(State {
        queue: queue(3),
        ..State::default()
    });

    assert_eq!(named(&rig, "PrimaryButton"), ["Play"]);
}

// nornheim: SOFT-143/AC3
#[test]
fn transport_bar_sets_position_and_length_in_the_data_style() {
    let rig = shown(playing());

    // The rows of the queue have no lengths yet: their tags have not come.
    let written: Vec<String> = named(&rig, "DataText")
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect();

    assert_eq!(written, ["0:10", "3:00"]);
}

// nornheim: SOFT-143/AC3
#[test]
fn queue_row_sets_its_length_in_the_data_style() {
    let rig = shown(State {
        queue: queue(3),
        ..State::default()
    });

    rig.shell.library_event(tags());

    assert!(
        named(&rig, "DataText").contains(&"3:07".to_string()),
        "the texts in the data style are {:?}",
        named(&rig, "DataText")
    );
}

// nornheim: SOFT-143/AC4
#[test]
fn queue_with_entries_names_its_columns_in_the_label_style() {
    let rig = shown(State {
        queue: queue(3),
        ..State::default()
    });

    assert_eq!(
        named(&rig, "LabelText"),
        ["Title", "Artist and album", "Length"]
    );
}

// nornheim: SOFT-144/AC3
#[test]
fn settings_in_a_window_too_low_for_them_scroll_to_the_last_setting() {
    let rig = showing(playing());
    let window = rig.shell.window().window();
    window.set_size(slint::PhysicalSize::new(1400, 420));
    rig.shell.window().show().unwrap();
    rig.activate("Settings");

    // The wheel is turned over the first setting, far enough to reach the
    // end of the pane.
    let first = rig.control("Output device");
    let (at, size) = (first.absolute_position(), first.size());
    window.dispatch_event(slint::platform::WindowEvent::PointerScrolled {
        position: slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0),
        delta_x: 0.0,
        delta_y: -2000.0,
    });

    // The pane that is open is the second of the window's three panels.
    let pane = ElementHandle::find_by_element_type_name(rig.shell.window(), "SurfacePanel")
        .nth(1)
        .expect("the window has a panel for the pane");
    let pane_bottom = pane.absolute_position().y + pane.size().height;
    let last = rig.control("Colours");
    let bottom = last.absolute_position().y + last.size().height;
    assert!(
        bottom <= pane_bottom,
        "the last setting ends at {bottom} and its pane at {pane_bottom}"
    );
}
