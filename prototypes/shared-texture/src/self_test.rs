//! Drives the prototype through its checks without a person watching.
//!
//! 1. Frame rate: frames arriving on screen over two seconds.
//! 2. A hundred window resizes. After each, the texture on screen must have the
//!    size of the visualization area.
//! 3. Screenshots during the resizes. The pixel in the middle of the area must
//!    have the colour the render thread drew into the texture on screen.
//! 4. GPU memory after the first and after the hundredth resize, which use the
//!    same window size.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::ComponentHandle;
use slint::wgpu_30::wgpu;

use crate::{Prototype, Shown};

const TICK: Duration = Duration::from_millis(10);
const FRAME_RATE_WINDOW: Duration = Duration::from_secs(2);
const RESIZES: usize = 100;
const SETTLE_TIMEOUT: Duration = Duration::from_secs(2);
const SNAPSHOT_EVERY: usize = 10;
const QUIET_BEFORE_MEASURING: Duration = Duration::from_millis(500);
/// A window size is requested in physical pixels, but the compositor sizes
/// windows in logical ones, so at a fractional display scale the result can be
/// off by rounding.
const WINDOW_SIZE_TOLERANCE: u32 = 2;
/// Per-channel difference allowed between the colour drawn and the screenshot.
const COLOR_TOLERANCE: i32 = 2;

pub struct Check {
    pub name: &'static str,
    pub passed: bool,
    pub detail: String,
}

#[derive(Default)]
pub struct Outcome {
    pub checks: Vec<Check>,
}

impl Outcome {
    pub fn passed(&self) -> bool {
        !self.checks.is_empty() && self.checks.iter().all(|check| check.passed)
    }
}

enum Phase {
    WaitForFirstFrame {
        since: Instant,
    },
    FrameRate {
        since: Instant,
        frames_at_start: u64,
    },
    Resize {
        index: usize,
        requested: (u32, u32),
        since: Instant,
    },
    /// Waiting before GPU memory is measured, so that the texture of the
    /// previous size has made its way back to the render thread and been freed.
    Quiet {
        index: usize,
        since: Instant,
    },
    Done,
}

struct Run {
    phase: Phase,
    device: wgpu::Device,
    resizes_settled: usize,
    resizes_honoured: usize,
    slowest_settle: Duration,
    snapshots_taken: usize,
    snapshots_matching: usize,
    snapshot_mismatches: Vec<String>,
    memory_after_first: Option<GpuMemory>,
    memory_after_last: Option<GpuMemory>,
}

/// The window size requested for each resize. The first and the last are the
/// same so that GPU memory can be compared like for like.
fn window_size(index: usize) -> (u32, u32) {
    if index == 0 || index == RESIZES - 1 {
        (800, 600)
    } else {
        (640 + 37 * (index % 9) as u32, 420 + 29 * (index % 7) as u32)
    }
}

/// GPU memory in use, in total and by the label of each allocation.
#[derive(Clone, Default)]
struct GpuMemory {
    total: u64,
    by_label: BTreeMap<String, (u64, usize)>,
}

impl GpuMemory {
    /// Bytes and count of the textures the render thread created.
    fn frames(&self) -> (u64, usize) {
        self.by_label
            .get(crate::renderer::FRAME_LABEL)
            .copied()
            .unwrap_or_default()
    }
}

fn gpu_memory(device: &wgpu::Device) -> Option<GpuMemory> {
    // Lets the device release what has been dropped before it is asked.
    let _ = device.poll(wgpu::PollType::Poll);
    let report = device.generate_allocator_report()?;
    let mut memory = GpuMemory {
        total: report.total_allocated_bytes,
        ..Default::default()
    };
    for allocation in &report.allocations {
        let entry = memory.by_label.entry(allocation.name.clone()).or_default();
        entry.0 += allocation.size;
        entry.1 += 1;
    }
    Some(memory)
}

pub fn start(
    app: &Prototype,
    shown: Rc<RefCell<Shown>>,
    device: wgpu::Device,
    adapter_info: wgpu::AdapterInfo,
) -> Rc<RefCell<Outcome>> {
    let outcome = Rc::new(RefCell::new(Outcome::default()));
    let run = RefCell::new(Run {
        phase: Phase::WaitForFirstFrame {
            since: Instant::now(),
        },
        device,
        resizes_settled: 0,
        resizes_honoured: 0,
        slowest_settle: Duration::ZERO,
        snapshots_taken: 0,
        snapshots_matching: 0,
        snapshot_mismatches: Vec::new(),
        memory_after_first: None,
        memory_after_last: None,
    });

    let timer = Rc::new(slint::Timer::default());
    let app_weak = app.as_weak();
    let result = outcome.clone();
    let timer_in_callback = timer.clone();
    timer.start(slint::TimerMode::Repeated, TICK, move || {
        let Some(app) = app_weak.upgrade() else {
            return;
        };
        let mut run = run.borrow_mut();
        step(&mut run, &app, &shown, &result, &adapter_info);
        if matches!(run.phase, Phase::Done) {
            timer_in_callback.stop();
            let _ = slint::quit_event_loop();
        }
    });

    outcome
}

fn request_resize(app: &Prototype, index: usize) -> Phase {
    let requested = window_size(index);
    app.window()
        .set_size(slint::PhysicalSize::new(requested.0, requested.1));
    Phase::Resize {
        index,
        requested,
        since: Instant::now(),
    }
}

fn step(
    run: &mut Run,
    app: &Prototype,
    shown: &Rc<RefCell<Shown>>,
    outcome: &Rc<RefCell<Outcome>>,
    adapter_info: &wgpu::AdapterInfo,
) {
    match run.phase {
        Phase::WaitForFirstFrame { since } => {
            let frames = shown.borrow().frames_shown;
            if frames > 0 {
                run.phase = Phase::FrameRate {
                    since: Instant::now(),
                    frames_at_start: frames,
                };
            } else if since.elapsed() > Duration::from_secs(5) {
                outcome.borrow_mut().checks.push(Check {
                    name: "A frame from the render thread reaches the screen",
                    passed: false,
                    detail: "no frame within five seconds".into(),
                });
                run.phase = Phase::Done;
            }
        }
        Phase::FrameRate {
            since,
            frames_at_start,
        } => {
            let elapsed = since.elapsed();
            if elapsed >= FRAME_RATE_WINDOW {
                let frames = shown.borrow().frames_shown - frames_at_start;
                let rate = frames as f64 / elapsed.as_secs_f64();
                outcome.borrow_mut().checks.push(Check {
                    name: "Frames from the render thread are shown at display rate",
                    passed: rate >= 55.0,
                    detail: format!(
                        "{rate:.1} frames per second over {:.1} s",
                        elapsed.as_secs_f64()
                    ),
                });
                run.phase = request_resize(app, 0);
            }
        }
        Phase::Resize {
            index,
            requested,
            since,
        } => {
            let window = app.window().size();
            let honoured = window.width.abs_diff(requested.0) <= WINDOW_SIZE_TOLERANCE
                && window.height.abs_diff(requested.1) <= WINDOW_SIZE_TOLERANCE;
            let (area, frame_size, color) = {
                let shown = shown.borrow();
                (
                    shown.area,
                    shown.frame.as_ref().map(|frame| frame.size()),
                    shown.frame.as_ref().map(|frame| frame.color),
                )
            };
            let settled = honoured && frame_size == Some(area);
            let timed_out = since.elapsed() > SETTLE_TIMEOUT;
            if !settled && !timed_out {
                return;
            }

            if honoured {
                run.resizes_honoured += 1;
            }
            if settled {
                run.resizes_settled += 1;
                run.slowest_settle = run.slowest_settle.max(since.elapsed());
            }

            if settled && index % SNAPSHOT_EVERY == 0 {
                check_snapshot(run, app, color.expect("a settled resize has a frame"));
            }
            run.phase = if index == 0 || index == RESIZES - 1 {
                Phase::Quiet {
                    index,
                    since: Instant::now(),
                }
            } else {
                request_resize(app, index + 1)
            };
        }
        Phase::Quiet { index, since } => {
            if since.elapsed() < QUIET_BEFORE_MEASURING {
                return;
            }
            if index == 0 {
                run.memory_after_first = gpu_memory(&run.device);
                run.phase = request_resize(app, 1);
            } else {
                run.memory_after_last = gpu_memory(&run.device);
                report(run, outcome, adapter_info);
                run.phase = Phase::Done;
            }
        }
        Phase::Done => {}
    }
}

/// Compares the middle of a screenshot of the window, which lies inside the
/// visualization area, with the colour drawn into the texture on screen.
fn check_snapshot(run: &mut Run, app: &Prototype, expected: [u8; 3]) {
    run.snapshots_taken += 1;
    let snapshot = match app.window().take_snapshot() {
        Ok(snapshot) => snapshot,
        Err(error) => {
            run.snapshot_mismatches
                .push(format!("snapshot failed: {error}"));
            return;
        }
    };
    let (width, height) = (snapshot.width() as usize, snapshot.height() as usize);
    let pixel = snapshot.as_slice()[(height / 2) * width + width / 2];
    let actual = [pixel.r, pixel.g, pixel.b];
    let matches = actual.iter().zip(expected).all(|(actual, expected)| {
        (i32::from(*actual) - i32::from(expected)).abs() <= COLOR_TOLERANCE
    });
    if matches {
        run.snapshots_matching += 1;
    } else {
        run.snapshot_mismatches
            .push(format!("drew {expected:?}, screenshot shows {actual:?}"));
    }
}

fn report(run: &Run, outcome: &Rc<RefCell<Outcome>>, adapter_info: &wgpu::AdapterInfo) {
    let mut outcome = outcome.borrow_mut();

    outcome.checks.push(Check {
        name: "The window takes the size requested, to within display-scale rounding",
        passed: run.resizes_honoured == RESIZES,
        detail: format!("{} of {RESIZES} resizes", run.resizes_honoured),
    });
    outcome.checks.push(Check {
        name: "After a resize the texture on screen has the size of the area",
        passed: run.resizes_settled == RESIZES,
        detail: format!(
            "{} of {RESIZES} resizes; slowest took {} ms",
            run.resizes_settled,
            run.slowest_settle.as_millis()
        ),
    });
    outcome.checks.push(Check {
        name: "A screenshot shows the colour drawn into the texture on screen",
        passed: run.snapshots_taken > 0 && run.snapshots_matching == run.snapshots_taken,
        detail: format!(
            "{} of {} screenshots{}",
            run.snapshots_matching,
            run.snapshots_taken,
            if run.snapshot_mismatches.is_empty() {
                String::new()
            } else {
                format!("; {}", run.snapshot_mismatches.join("; "))
            }
        ),
    });
    const FRAME_MEMORY: &str = "Visualization textures hold the same GPU memory after the hundredth resize as after the first";
    let mut other_changes = Vec::new();
    match (&run.memory_after_first, &run.memory_after_last) {
        (Some(first), Some(last)) => {
            let (first_bytes, first_count) = first.frames();
            let (last_bytes, last_count) = last.frames();
            outcome.checks.push(Check {
                name: FRAME_MEMORY,
                passed: first.frames() == last.frames(),
                detail: format!(
                    "{first_count} textures, {first_bytes} bytes after the first; {last_count} textures, {last_bytes} bytes after the hundredth"
                ),
            });
            other_changes.push(format!(
                "total GPU memory: {} bytes after the first resize, {} bytes after the hundredth",
                first.total, last.total
            ));
            let labels: std::collections::BTreeSet<&String> =
                first.by_label.keys().chain(last.by_label.keys()).collect();
            for label in labels {
                let before = first.by_label.get(label).copied().unwrap_or_default();
                let after = last.by_label.get(label).copied().unwrap_or_default();
                if before != after {
                    other_changes.push(format!(
                        "\"{label}\": {} allocations, {} bytes -> {} allocations, {} bytes",
                        before.1, before.0, after.1, after.0
                    ));
                }
            }
        }
        _ => outcome.checks.push(Check {
            name: FRAME_MEMORY,
            passed: false,
            detail: "this backend gives no allocator report".into(),
        }),
    }

    let session = std::env::var("WAYLAND_DISPLAY")
        .ok()
        .filter(|value| !value.is_empty())
        .map_or("X11", |_| "Wayland");
    println!(
        "adapter: {} ({:?}, {})",
        adapter_info.name, adapter_info.backend, adapter_info.driver
    );
    println!("windowing: {session}\n");
    println!("| Check | Result | Detail |");
    println!("|---|---|---|");
    for check in &outcome.checks {
        println!(
            "| {} | {} | {} |",
            check.name,
            if check.passed { "pass" } else { "FAIL" },
            check.detail
        );
    }
    if !other_changes.is_empty() {
        println!("\nGPU memory by allocation label, where it changed:\n");
        for change in other_changes {
            println!("- {change}");
        }
    }
}
