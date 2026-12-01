//! The visualizer fixture drawing through the GPU interface, on a real
//! device, with the pixels read back.

mod common;

use softaux_plugin_host::bindings::types::ParamValue;
use softaux_test_fixtures::model::visualizer::{Mode, PARAM_BRIGHTNESS, color, pixel};

use common::{audio, rig};

// nornheim: SOFT-27/AC7, SOFT-27/AC8
#[test]
fn frame_fills_the_target_with_the_colour_of_the_audio_it_was_given() {
    let mut rig = rig(Mode::Good);

    rig.frame(&audio(0.5, 0.25, 1.0)).unwrap();

    assert!(
        rig.pixel_error(pixel(color(0.5, 0.25, 1.0, 1.0))) <= 1,
        "the pixel was {:?}",
        rig.pixel()
    );
}

// nornheim: SOFT-27/AC7, SOFT-27/AC8
#[test]
fn next_frame_with_other_audio_fills_the_target_with_the_other_colour() {
    let mut rig = rig(Mode::Good);
    rig.frame(&audio(0.5, 0.25, 1.0)).unwrap();

    rig.frame(&audio(1.0, 0.0, 0.2)).unwrap();

    assert!(
        rig.pixel_error(pixel(color(1.0, 0.0, 0.2, 1.0))) <= 1,
        "the pixel was {:?}",
        rig.pixel()
    );
}

// nornheim: SOFT-27/AC7
#[test]
fn parameter_set_between_frames_changes_the_colour_of_the_next_frame() {
    let mut rig = rig(Mode::Good);

    rig.visualizer
        .set_param(PARAM_BRIGHTNESS, ParamValue::Number(0.5))
        .unwrap();
    rig.frame(&audio(1.0, 0.5, 0.2)).unwrap();

    assert!(
        rig.pixel_error(pixel(color(1.0, 0.5, 0.2, 0.5))) <= 1,
        "the pixel was {:?}",
        rig.pixel()
    );
}

// nornheim: SOFT-27
#[test]
fn well_behaved_plugin_has_no_call_recorded_as_not_valid() {
    let mut rig = rig(Mode::Good);

    rig.frame(&audio(0.5, 0.25, 1.0)).unwrap();

    assert_eq!(rig.invalid_calls(), [] as [&str; 0]);
}

// nornheim: SOFT-27/AC6
#[test]
fn resize_lets_the_plugin_make_its_pipeline_again_and_draw_with_it() {
    let mut rig = rig(Mode::Good);

    rig.visualizer.resize(common::surface()).unwrap();
    rig.frame(&audio(0.25, 0.5, 0.75)).unwrap();

    assert!(
        rig.pixel_error(pixel(color(0.25, 0.5, 0.75, 1.0))) <= 1,
        "the pixel was {:?} and these calls were not valid: {:?}",
        rig.pixel(),
        rig.invalid_calls()
    );
}

// Calls that are not valid

// nornheim: SOFT-27/AC5, SOFT-27/AC6
#[test]
fn shader_module_created_in_frame_is_recorded_as_not_valid_for_that_call() {
    let mut rig = rig(Mode::LateShader);

    rig.frame(&audio(0.5, 0.25, 1.0)).unwrap();

    assert_eq!(rig.invalid_calls(), ["gpu-device.create-shader-module"]);
}

// nornheim: SOFT-27/AC6
#[test]
fn shader_module_refused_in_frame_is_said_to_belong_in_init_and_resize() {
    let mut rig = rig(Mode::LateShader);

    rig.frame(&audio(0.5, 0.25, 1.0)).unwrap();

    let message = rig
        .visualizer
        .gpu()
        .recent_errors()
        .next()
        .unwrap()
        .message
        .clone();
    assert_eq!(
        message,
        "shader modules and pipelines can be created only during init and resize"
    );
}

// nornheim: SOFT-27/AC5
#[test]
fn call_wgpu_finds_not_valid_is_recorded_against_the_function_called() {
    let mut rig = rig(Mode::InvalidCall);

    rig.frame(&audio(0.5, 0.25, 1.0)).unwrap();

    assert_eq!(rig.invalid_calls(), ["gpu-device.create-bind-group"]);
}

// nornheim: SOFT-27
#[test]
fn frame_with_a_call_that_is_not_valid_still_draws_what_is_valid() {
    let mut rig = rig(Mode::InvalidCall);

    rig.frame(&audio(0.5, 0.25, 1.0)).unwrap();

    assert!(
        rig.pixel_error(pixel(color(0.5, 0.25, 1.0, 1.0))) <= 1,
        "the pixel was {:?}",
        rig.pixel()
    );
}

// nornheim: SOFT-27/AC5
#[test]
fn count_of_calls_that_were_not_valid_is_one_per_frame_that_made_one() {
    let mut rig = rig(Mode::InvalidCall);
    for _ in 0..3 {
        rig.frame(&audio(0.5, 0.25, 1.0)).unwrap();
    }

    assert_eq!(rig.visualizer.gpu().take_error_count(), 3);
}

// The virtual device

// nornheim: SOFT-27
#[test]
fn plugin_holds_the_same_number_of_objects_after_every_frame() {
    let mut rig = rig(Mode::Good);
    rig.frame(&audio(0.5, 0.25, 1.0)).unwrap();
    let after_first = rig.visualizer.gpu().objects();
    for _ in 0..10 {
        rig.frame(&audio(0.5, 0.25, 1.0)).unwrap();
    }

    assert_eq!(rig.visualizer.gpu().objects(), after_first);
}

// nornheim: SOFT-28/AC7
#[test]
fn uniform_buffer_the_plugin_made_is_counted_as_its_gpu_memory() {
    let mut rig = rig(Mode::Good);

    assert_eq!(rig.visualizer.gpu().memory_used(), 16);
}
