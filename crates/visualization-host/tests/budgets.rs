//! Budgets and faults: what happens to a visualizer that is slow, greedy
//! or broken, on a real device.

mod common;

use std::time::Duration;

use softaux_test_fixtures::model::visualizer::{GREEDY_TEXTURE_SIDE, Mode, color, pixel};
use softaux_visualization_host::supervisor::{Budgets, FrameOutcome, StopReason, Supervised};
use softaux_visualization_host::visualizer::VisualizerTimes;

use common::{MIB, SIDE, audio, device, info, read_pixel, start, target};

/// The fixture in a mode, under watch, with a target to draw into.
struct Rig {
    device: wgpu::Device,
    queue: wgpu::Queue,
    supervised: Supervised,
    target: wgpu::Texture,
}

fn rig_with(mode: Mode, budgets: Budgets, times: VisualizerTimes) -> Rig {
    let (device, queue) = device();
    let visualizer = start(&device, &queue, mode, 64 * MIB, times).unwrap();
    Rig {
        supervised: Supervised::new(visualizer, device.clone(), queue.clone(), budgets),
        target: target(&device),
        device,
        queue,
    }
}

/// Budgets that a frame of any speed stays within, so that only the fault
/// under test stops the visualizer.
fn roomy() -> Budgets {
    Budgets {
        cpu_per_frame: Duration::from_secs(60),
        gpu_per_frame: Duration::from_secs(60),
        ..Budgets::default()
    }
}

fn rig(mode: Mode) -> Rig {
    rig_with(mode, roomy(), common::patient())
}

impl Rig {
    fn frame(&mut self) -> FrameOutcome {
        let view = self
            .target
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.supervised.frame(info(), &audio(0.5, 0.25, 1.0), view)
    }

    fn frames(&mut self, count: usize) -> Vec<FrameOutcome> {
        (0..count).map(|_| self.frame()).collect()
    }

    /// Lets the GPU finish everything submitted so far.
    fn wait_for_gpu(&self) {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
    }
}

fn drawn(outcome: &FrameOutcome) -> bool {
    matches!(outcome, FrameOutcome::Drawn { .. })
}

// GPU memory

// nornheim: SOFT-28/AC7
#[test]
fn texture_that_would_pass_the_gpu_memory_budget_is_refused_for_that_call() {
    let mut rig = rig(Mode::Greedy);

    rig.frames(4);

    let refused: Vec<&str> = rig
        .supervised
        .visualizer_mut()
        .unwrap()
        .gpu()
        .recent_errors()
        .map(|error| error.call)
        .collect();
    assert_eq!(refused, ["gpu-device.create-texture"]);
}

// nornheim: SOFT-28/AC7
#[test]
fn gpu_memory_in_use_stops_at_what_fits_the_budget() {
    let mut rig = rig(Mode::Greedy);

    rig.frames(6);

    // Three textures fit in 64 MiB beside the uniform buffer; a fourth
    // does not.
    let texture = u64::from(GREEDY_TEXTURE_SIDE).pow(2) * 4;
    assert_eq!(rig.supervised.gpu_memory_used(), 3 * texture + 16);
}

// nornheim: SOFT-28/AC7
#[test]
fn plugin_at_its_gpu_memory_budget_still_draws_with_what_it_has() {
    let mut rig = rig(Mode::Greedy);

    rig.frames(6);

    let middle = read_pixel(&rig.device, &rig.queue, &rig.target, SIDE / 2, SIDE / 2);
    let expected = pixel(color(0.5, 0.25, 1.0, 1.0));
    let error = (0..4)
        .map(|channel| middle[channel].abs_diff(expected[channel]))
        .max();
    assert!(error <= Some(1), "the pixel was {middle:?}");
}

// nornheim: SOFT-28/AC7
#[test]
fn another_user_of_the_device_creates_a_texture_while_a_plugin_is_at_its_budget() {
    let mut rig = rig(Mode::Greedy);
    rig.frames(6);

    let scope = rig.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let _texture = target(&rig.device);

    assert_eq!(
        pollster::block_on(scope.pop()).map(|error| error.to_string()),
        None
    );
}

// Time

// nornheim: SOFT-28/AC2
#[test]
fn cpu_time_of_a_frame_is_measured() {
    let mut rig = rig(Mode::Slow);

    rig.frame();

    assert!(
        rig.supervised.last_cpu_time() > Duration::from_millis(1),
        "the time measured was {:?}",
        rig.supervised.last_cpu_time()
    );
}

// nornheim: SOFT-28/AC2
#[test]
fn gpu_time_of_a_frame_is_measured_once_the_gpu_has_finished_it() {
    let mut rig = rig(Mode::Good);
    rig.frame();
    rig.wait_for_gpu();

    rig.frame();

    assert!(
        rig.supervised.last_gpu_time() > Duration::ZERO,
        "the time measured was {:?}",
        rig.supervised.last_gpu_time()
    );
}

fn tight() -> Budgets {
    Budgets {
        cpu_per_frame: Duration::from_millis(1),
        sustained_overruns: 3,
        ..roomy()
    }
}

// nornheim: SOFT-28/AC8
#[test]
fn frame_after_one_that_was_over_its_cpu_budget_is_dropped() {
    let mut rig = rig_with(Mode::Slow, tight(), common::patient());
    rig.frame();

    assert_eq!(rig.frame(), FrameOutcome::Dropped);
}

// nornheim: SOFT-28/AC8
#[test]
fn visualizer_that_stays_over_budget_is_stopped_as_over_budget() {
    let mut rig = rig_with(Mode::Slow, tight(), common::patient());

    let outcomes = rig.frames(6);

    assert!(
        matches!(
            outcomes.last(),
            Some(FrameOutcome::Stopped(StopReason::OverBudget { .. }))
        ),
        "the outcomes were {outcomes:?}"
    );
}

// nornheim: SOFT-28
#[test]
fn visualizer_within_budget_has_every_frame_drawn() {
    let mut rig = rig(Mode::Good);

    let outcomes = rig.frames(5);

    assert_eq!(outcomes.iter().filter(|outcome| drawn(outcome)).count(), 5);
}

// Faults

// nornheim: SOFT-28/AC9
#[test]
fn visualizer_that_traps_is_stopped_as_trapped() {
    let mut rig = rig(Mode::Trap);

    let outcome = rig.frame();

    assert!(
        matches!(outcome, FrameOutcome::Stopped(StopReason::Trapped(_))),
        "the outcome was {outcome:?}"
    );
}

// nornheim: SOFT-28/AC9
#[test]
fn visualizer_that_hangs_is_stopped_at_its_time_limit() {
    let times = VisualizerTimes {
        frame: Duration::from_millis(50),
        ..common::patient()
    };
    let mut rig = rig_with(Mode::Hang, roomy(), times);

    assert_eq!(
        rig.frame(),
        FrameOutcome::Stopped(StopReason::TimeLimit(Duration::from_millis(50)))
    );
}

// nornheim: SOFT-28/AC9
#[test]
fn visualizer_that_keeps_making_calls_that_are_not_valid_is_stopped_naming_the_call() {
    let budgets = Budgets {
        sustained_invalid_frames: 3,
        ..roomy()
    };
    let mut rig = rig_with(Mode::InvalidCall, budgets, common::patient());

    let outcomes = rig.frames(3);

    let Some(FrameOutcome::Stopped(StopReason::ValidationErrors(error))) = outcomes.last() else {
        panic!("the outcomes were {outcomes:?}");
    };
    assert_eq!(error.call, "gpu-device.create-bind-group");
}

// nornheim: SOFT-28/AC9
#[test]
fn stopped_visualizer_gives_the_reason_for_every_later_frame() {
    let mut rig = rig(Mode::Trap);
    let first = rig.frame();

    assert_eq!(rig.frame(), first);
}

// nornheim: SOFT-28/AC10
#[test]
fn stopped_visualizer_has_no_gpu_memory_attributed_to_it() {
    let mut rig = rig(Mode::Greedy);
    rig.frames(3);

    rig.supervised
        .stop(StopReason::Trapped("stopped by the test".into()));

    assert_eq!(rig.supervised.gpu_memory_used(), 0);
}

// nornheim: SOFT-28/AC10
#[test]
fn textures_of_a_stopped_visualizer_are_given_back_to_the_device() {
    let mut rig = rig(Mode::Greedy);
    rig.wait_for_gpu();
    let texture = u64::from(GREEDY_TEXTURE_SIDE).pow(2) * 4;
    let before = rig
        .device
        .generate_allocator_report()
        .map(|report| report.total_allocated_bytes);
    rig.frames(3);
    rig.wait_for_gpu();
    let during = rig
        .device
        .generate_allocator_report()
        .map(|report| report.total_allocated_bytes);

    rig.supervised
        .stop(StopReason::Trapped("stopped by the test".into()));
    rig.wait_for_gpu();

    let after = rig
        .device
        .generate_allocator_report()
        .map(|report| report.total_allocated_bytes);
    // Where the back end reports its allocations, what the three textures
    // took is no longer allocated.
    if let (Some(during), Some(after)) = (during, after) {
        assert!(
            during - after >= 3 * texture,
            "allocated before, during and after: {before:?}, {during}, {after}"
        );
    }
}
