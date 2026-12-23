//! The visualization view: where a frame goes, when the host is told of
//! the area, and how frames come and go.

mod common;

use std::time::Duration;

use slint::{ComponentHandle, Model};
use softaux_playback_core::core::{Command, PluginCommand};
use softaux_playback_core::state::{
    Change, Notice, Origin, Param, ParamKind, PluginInfo, PluginKind, Plugins, Scale, State,
    Visualizer,
};
use softaux_ui_shell::shell::{SETTLE, placement};
use softaux_ui_shell::ui;
use softaux_visualization_host::target::{Frame, SurfaceSize};

use common::{Rig, Told, playing, showing};

fn visualizer(id: &str, name: &str) -> PluginInfo {
    PluginInfo {
        id: id.into(),
        name: name.into(),
        version: "1.0.0".into(),
        kind: PluginKind::Visualizer,
        origin: Origin::Installed,
        author: None,
        description: None,
        license: None,
        works: Vec::new(),
        params: vec![Param {
            id: "speed".into(),
            name: "Speed".into(),
            unit: None,
            kind: ParamKind::Float {
                min: 0.0,
                max: 10.0,
                default: 1.0,
                scale: Scale::Linear,
                step: None,
            },
        }],
        presets: Vec::new(),
        extensions: Vec::new(),
        media_types: Vec::new(),
    }
}

/// A state with two visualizers installed, the second one drawing.
fn with_visualizers() -> State {
    State {
        plugins: Plugins {
            installed: vec![
                visualizer("org.example.scope", "Scope"),
                visualizer("org.example.bars", "Bars"),
            ],
            rejected: Vec::new(),
        },
        visualizer: Visualizer {
            selected: Some("org.example.bars".into()),
            shown: false,
            settings: Vec::new(),
        },
        ..playing()
    }
}

fn view(rig: &Rig) -> ui::VisualizationView<'_> {
    rig.shell.window().global::<ui::VisualizationView>()
}

/// Opens the visualization pane as the listener does.
fn open(rig: &Rig) {
    rig.activate("Visualization");
}

/// Lets the time pass that an area has to keep its size.
fn settle() {
    i_slint_backend_testing::mock_elapsed_time(SETTLE + Duration::from_millis(10));
}

fn surfaces(rig: &Rig) -> Vec<SurfaceSize> {
    rig.visualization
        .borrow()
        .iter()
        .filter_map(|told| match told {
            Told::Surface(Some(surface)) => Some(*surface),
            _ => None,
        })
        .collect()
}

fn texture(width: u32, height: u32) -> wgpu::Texture {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("a GPU, or a software one, is there to test with");
    let (device, _queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

fn frame(width: u32, height: u32) -> Frame {
    Frame {
        texture: texture(width, height),
        width,
        height,
    }
}

// Where a frame goes

// nornheim: SOFT-33
#[test]
fn frame_in_an_area_on_whole_pixels_is_the_size_of_the_area() {
    let placed = placement((150.0, 0.0), (600.0, 400.0), 1.0);

    assert_eq!(
        (
            placed.pixels,
            placed.x,
            placed.y,
            placed.width,
            placed.height
        ),
        ((600, 400), 0.0, 0.0, 600.0, 400.0)
    );
}

// nornheim: SOFT-33/AC10
#[test]
fn frame_at_a_fractional_scale_has_as_many_texels_as_the_image_covers_device_pixels() {
    let scale = 1.7;

    let placed = placement((150.3, 36.1), (600.2, 400.4), scale);

    let covered = (
        (placed.width * scale).round() as u32,
        (placed.height * scale).round() as u32,
    );
    assert_eq!(placed.pixels, covered);
}

// nornheim: SOFT-33/AC10
#[test]
fn image_at_a_fractional_scale_starts_on_a_device_pixel() {
    let scale = 1.7;

    let placed = placement((150.3, 36.1), (600.2, 400.4), scale);

    let left = (150.3 + placed.x) * scale;
    let top = (36.1 + placed.y) * scale;
    assert!(
        (left - left.round()).abs() < 0.01 && (top - top.round()).abs() < 0.01,
        "the image starts at {left}, {top} in device pixels"
    );
}

// nornheim: SOFT-33/AC10
#[test]
fn image_at_a_fractional_scale_stays_within_the_area() {
    let placed = placement((150.3, 36.1), (600.2, 400.4), 1.7);

    assert!(
        placed.x >= 0.0
            && placed.y >= 0.0
            && placed.x + placed.width <= 600.2 + 0.001
            && placed.y + placed.height <= 400.4 + 0.001,
        "the image was placed at {placed:?}"
    );
}

// Telling the host of the area

// nornheim: SOFT-33/AC7
#[test]
fn host_is_told_the_areas_size_in_device_pixels_and_the_scale() {
    let rig = showing(with_visualizers());
    open(&rig);

    view(&rig).invoke_area(150.0, 0.0, 600.0, 400.0);
    settle();

    assert_eq!(
        surfaces(&rig),
        [SurfaceSize {
            width: 600,
            height: 400,
            scale: 1.0
        }]
    );
}

// nornheim: SOFT-33/AC7
#[test]
fn area_that_keeps_changing_size_is_told_once_when_it_settles() {
    let rig = showing(with_visualizers());
    open(&rig);

    // A window being dragged larger.
    for width in [600.0, 640.0, 700.0, 760.0, 800.0] {
        view(&rig).invoke_area(150.0, 0.0, width, 400.0);
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
    }
    settle();

    assert_eq!(
        surfaces(&rig),
        [SurfaceSize {
            width: 800,
            height: 400,
            scale: 1.0
        }]
    );
}

// nornheim: SOFT-33/AC7
#[test]
fn area_told_twice_at_the_same_size_is_reported_once() {
    let rig = showing(with_visualizers());
    open(&rig);
    view(&rig).invoke_area(150.0, 0.0, 600.0, 400.0);
    settle();

    view(&rig).invoke_area(150.0, 0.0, 600.0, 400.0);
    settle();

    assert_eq!(surfaces(&rig).len(), 1);
}

// Shown and hidden

fn visibility(rig: &Rig) -> Vec<bool> {
    rig.visualization
        .borrow()
        .iter()
        .filter_map(|told| match told {
            Told::Visible(visible) => Some(*visible),
            _ => None,
        })
        .collect()
}

// nornheim: SOFT-33/AC8
#[test]
fn opening_the_visualization_pane_tells_the_host_it_is_shown() {
    let rig = showing(with_visualizers());

    open(&rig);

    assert_eq!(visibility(&rig), [true]);
}

// nornheim: SOFT-33/AC8
#[test]
fn opening_another_pane_tells_the_host_the_visualization_is_hidden() {
    let rig = showing(with_visualizers());
    open(&rig);

    rig.activate("Queue");

    assert_eq!(visibility(&rig), [true, false]);
}

// nornheim: SOFT-33
#[test]
fn showing_the_visualization_is_kept_by_playback_core() {
    let rig = showing(with_visualizers());

    open(&rig);

    assert!(
        rig.commands()
            .contains(&Command::Plugin(PluginCommand::ShowVisualizer(true)))
    );
}

// Frames

/// A shell with the visualization pane open and an area of 64 by 48.
fn with_area() -> Rig {
    let rig = showing(with_visualizers());
    open(&rig);
    view(&rig).invoke_area(150.0, 0.0, 64.0, 48.0);
    settle();
    rig.visualization.borrow_mut().clear();
    rig
}

// nornheim: SOFT-33/AC11
#[test]
fn frame_handed_over_is_set_as_the_image() {
    let rig = with_area();

    rig.shell.frame(frame(64, 48));

    assert!(view(&rig).get_has_frame());
}

// nornheim: SOFT-33/AC11
#[test]
fn next_frame_hands_back_the_texture_of_the_one_it_replaces() {
    let rig = with_area();
    rig.shell.frame(frame(64, 48));

    rig.shell.frame(frame(64, 48));

    assert_eq!(*rig.visualization.borrow(), [Told::GivenBack(64, 48)]);
}

// nornheim: SOFT-33
#[test]
fn frame_of_another_size_than_the_area_goes_straight_back() {
    let rig = with_area();

    rig.shell.frame(frame(100, 30));

    assert_eq!(*rig.visualization.borrow(), [Told::GivenBack(100, 30)]);
}

/// The state of [`with_visualizers`] with no visualizer chosen.
fn with_none_chosen() -> Change {
    let mut state = with_visualizers();
    state.visualizer.selected = None;
    Change::Everything(Box::new(state))
}

// nornheim: SOFT-33
#[test]
fn frame_on_screen_is_taken_down_when_the_listener_chooses_no_visualizer() {
    let rig = with_area();
    rig.shell.frame(frame(64, 48));

    rig.shell.apply(&with_none_chosen());

    assert!(!view(&rig).get_has_frame());
}

// nornheim: SOFT-33
#[test]
fn texture_of_the_frame_on_screen_goes_back_when_the_listener_chooses_no_visualizer() {
    let rig = with_area();
    rig.shell.frame(frame(64, 48));

    rig.shell.apply(&with_none_chosen());

    assert_eq!(*rig.visualization.borrow(), [Told::GivenBack(64, 48)]);
}

// nornheim: SOFT-33
#[test]
fn frame_that_arrives_with_no_visualizer_chosen_goes_straight_back() {
    let rig = with_area();
    rig.shell.apply(&with_none_chosen());
    rig.visualization.borrow_mut().clear();

    rig.shell.frame(frame(64, 48));

    assert_eq!(
        (
            view(&rig).get_has_frame(),
            rig.visualization.borrow().clone()
        ),
        (false, vec![Told::GivenBack(64, 48)])
    );
}

// Choosing a visualizer

// nornheim: SOFT-33/AC5
#[test]
fn installed_visualizers_are_offered_after_the_choice_of_none() {
    let rig = showing(with_visualizers());

    let offered: Vec<String> = view(&rig)
        .get_visualizers()
        .iter()
        .map(|name| name.to_string())
        .collect();
    assert_eq!(offered, ["None", "Scope", "Bars"]);
}

// nornheim: SOFT-33/AC5
#[test]
fn visualizer_that_draws_is_the_one_shown_as_chosen() {
    let rig = showing(with_visualizers());

    assert_eq!(view(&rig).get_selected(), 1);
}

// nornheim: SOFT-33/AC5
#[test]
fn choosing_a_visualizer_selects_its_plugin() {
    let rig = showing(with_visualizers());

    view(&rig).invoke_select(0);

    assert_eq!(
        rig.commands(),
        [Command::Plugin(PluginCommand::SelectVisualizer(Some(
            "org.example.scope".into()
        )))]
    );
}

// nornheim: SOFT-33/AC5
#[test]
fn choosing_none_selects_no_visualizer() {
    let rig = showing(with_visualizers());

    view(&rig).invoke_select(-1);

    assert_eq!(
        rig.commands(),
        [Command::Plugin(PluginCommand::SelectVisualizer(None))]
    );
}

// nornheim: SOFT-33/AC5
#[test]
fn panel_in_the_visualization_pane_is_the_chosen_visualizers() {
    let rig = showing(with_visualizers());

    open(&rig);

    assert_eq!(rig.shell.window().global::<ui::Panel>().get_title(), "Bars");
}

// A window of its own

// nornheim: SOFT-33/AC1
#[test]
fn own_window_button_moves_the_visualization_into_a_window_of_its_own() {
    let rig = showing(with_visualizers());
    open(&rig);

    rig.activate("Show the visualization in its own window");

    assert!(rig.shell.has_visualization_window());
}

// nornheim: SOFT-33/AC1, SOFT-33/AC8
#[test]
fn visualization_in_its_own_window_stays_shown_when_another_pane_is_opened() {
    let rig = showing(with_visualizers());
    open(&rig);
    rig.activate("Show the visualization in its own window");

    rig.activate("Queue");

    assert_eq!(visibility(&rig).last(), Some(&true));
}

// When the visualizer stops

// nornheim: SOFT-30/AC5
#[test]
fn stopped_visualizer_is_announced_with_its_name_and_the_reason() {
    let rig = showing(with_visualizers());

    rig.shell.apply(&Change::Notice(Notice::VisualizerStopped {
        plugin: "org.example.bars".into(),
        reason: "it stayed over its time budget".into(),
    }));

    assert_eq!(
        rig.control("Notice").accessible_value().as_deref(),
        Some("The visualizer Bars was stopped: it stayed over its time budget")
    );
}
