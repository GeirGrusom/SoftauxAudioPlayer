//! The scheduler: which audio a frame is drawn from, when frames are drawn,
//! and how target textures go round. On a real device, stepped by the test.

mod common;

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use softaux_audio_engine::tap;
use softaux_plugin_host::bindings::types::{ParamValue, TrackInfo};
use softaux_test_fixtures::model::visualizer::{Mode, PARAM_BRIGHTNESS, alpha_after};
use softaux_visualization_host::analysis::WINDOW;
use softaux_visualization_host::host::{Command, THREAD_NAME, VisualizationHost};
use softaux_visualization_host::scheduler::{
    AudioSource, AudioWindow, Event, Scheduler, TapAudio, Tick,
};
use softaux_visualization_host::supervisor::StopReason;
use softaux_visualization_host::target::{Frame, POOL_SIZE, SurfaceSize};

use common::{device, read_pixel, runtime, spec};

const SURFACE: SurfaceSize = SurfaceSize {
    width: 64,
    height: 48,
    scale: 1.0,
};

/// Audio of one level on every sample, which the fixture draws as the red
/// of its colour. The level can be changed, and the thread that asks for
/// audio is noted.
#[derive(Clone)]
struct Level {
    level: Arc<Mutex<f32>>,
    asked_on: Arc<Mutex<Option<String>>>,
}

impl Level {
    fn new(level: f32) -> Self {
        Self {
            level: Arc::new(Mutex::new(level)),
            asked_on: Arc::new(Mutex::new(None)),
        }
    }
}

impl AudioSource for Level {
    fn window(&mut self, _moment: Instant) -> Option<AudioWindow> {
        *self.asked_on.lock().unwrap() = std::thread::current().name().map(str::to_owned);
        Some(AudioWindow {
            samples: vec![*self.level.lock().unwrap(); WINDOW],
            channels: 1,
            sample_rate: 48_000,
        })
    }
}

struct Rig {
    device: wgpu::Device,
    queue: wgpu::Queue,
    runtime: Arc<softaux_plugin_host::sandbox::PluginRuntime>,
    scheduler: Scheduler,
    frames: Receiver<Frame>,
    returns: Sender<wgpu::Texture>,
    events: Receiver<Event>,
    /// The time the test has reached.
    now: Instant,
}

/// A scheduler with the fixture selected in `mode`, an area to draw in and
/// audio at half level.
fn rig(mode: Mode) -> Rig {
    let (device, queue) = device();
    let runtime = runtime();
    let (frames_in, frames) = mpsc::channel();
    let (returns, returns_out) = mpsc::channel();
    let (events_in, events) = mpsc::channel();
    let mut scheduler = Scheduler::new(
        Arc::clone(&runtime),
        device.clone(),
        queue.clone(),
        frames_in,
        returns_out,
        events_in,
    );
    scheduler.set_audio(Some(Box::new(Level::new(0.5))));
    scheduler.set_surface(Some(SURFACE));
    scheduler.select(Some(spec(&runtime, mode, 1.0)));
    Rig {
        device,
        queue,
        runtime,
        scheduler,
        frames,
        returns,
        events,
        now: Instant::now(),
    }
}

impl Rig {
    /// Moves on by one frame interval and does what is due.
    fn tick(&mut self) -> Tick {
        self.now += self.scheduler.interval();
        self.scheduler.tick(self.now)
    }

    /// Draws a frame and takes it as the user interface would.
    fn frame(&mut self) -> Frame {
        let tick = self.tick();
        assert_eq!(
            tick,
            Tick::Drawn,
            "events: {:?}",
            self.events.try_iter().collect::<Vec<_>>()
        );
        self.frames.try_recv().expect("a frame was handed over")
    }

    /// The red and the alpha of the pixel in the middle of a frame.
    fn red_and_alpha(&self, frame: &Frame) -> (u8, u8) {
        let pixel = read_pixel(
            &self.device,
            &self.queue,
            &frame.texture,
            frame.width / 2,
            frame.height / 2,
        );
        (pixel[0], pixel[3])
    }
}

fn near(value: u8, expected: u8) -> bool {
    value.abs_diff(expected) <= 1
}

// Which audio

// nornheim: SOFT-29/AC1
#[test]
fn frame_is_drawn_from_the_audio_heard_at_the_moment_of_the_frame() {
    let mut rig = rig(Mode::Good);
    // A tap holding a quiet half second and then a loud one, the first
    // heard from `start`.
    let (mut writer, reader) = tap::tap(48_000, 1, Duration::from_secs(2));
    let start = Instant::now();
    writer.mark(start);
    writer.write(&vec![0.25; 24_000]);
    writer.write(&vec![1.0; 24_000]);
    rig.scheduler.set_audio(Some(Box::new(TapAudio(reader))));

    rig.now = start + Duration::from_millis(400);
    assert_eq!(rig.scheduler.tick(rig.now), Tick::Drawn);
    let quiet = rig.frames.try_recv().unwrap();
    rig.now = start + Duration::from_millis(900);
    assert_eq!(rig.scheduler.tick(rig.now), Tick::Drawn);
    let loud = rig.frames.try_recv().unwrap();

    let reds = (rig.red_and_alpha(&quiet).0, rig.red_and_alpha(&loud).0);
    assert!(
        near(reds.0, 64) && near(reds.1, 255),
        "the reds were {reds:?}"
    );
}

// nornheim: SOFT-29/AC1
#[test]
fn frame_drawn_while_nothing_plays_shows_silence() {
    let mut rig = rig(Mode::Good);
    rig.scheduler.set_audio(None);

    let frame = rig.frame();

    assert_eq!(rig.red_and_alpha(&frame).0, 0);
}

// When

// nornheim: SOFT-29/AC15
#[test]
fn tick_before_the_next_frame_is_due_draws_nothing() {
    let mut rig = rig(Mode::Good);
    rig.frame();

    let early = rig.now + rig.scheduler.interval() / 2;

    assert_eq!(rig.scheduler.tick(early), Tick::NotDue);
}

// nornheim: SOFT-29/AC8
#[test]
fn hidden_area_has_no_frames_drawn_for_it() {
    let mut rig = rig(Mode::Good);
    rig.frame();
    rig.scheduler.set_visible(false);

    let ticks = [rig.tick(), rig.tick(), rig.tick()];

    assert_eq!((ticks, rig.frames.try_iter().count()), ([Tick::Idle; 3], 0));
}

// nornheim: SOFT-29/AC8
#[test]
fn area_shown_again_has_frames_drawn_for_it_again() {
    let mut rig = rig(Mode::Good);
    rig.scheduler.set_visible(false);
    rig.tick();

    rig.scheduler.set_visible(true);

    assert_eq!(rig.tick(), Tick::Drawn);
}

// nornheim: SOFT-29
#[test]
fn scheduler_without_an_area_draws_nothing() {
    let mut rig = rig(Mode::Good);
    rig.scheduler.set_surface(None);

    assert_eq!(rig.tick(), Tick::Idle);
}

// nornheim: SOFT-29/AC15
#[test]
fn pace_follows_the_displays_rate_up_to_the_cap() {
    let mut rig = rig(Mode::Good);

    rig.scheduler.set_pace(144.0, 60.0);

    assert_eq!(
        rig.scheduler.interval(),
        Duration::from_secs_f64(1.0 / 60.0)
    );
}

// Target textures

// nornheim: SOFT-29/AC11
#[test]
fn frame_has_the_size_of_the_area() {
    let mut rig = rig(Mode::Good);

    let frame = rig.frame();

    assert_eq!(
        (frame.texture.width(), frame.texture.height()),
        (SURFACE.width, SURFACE.height)
    );
}

// nornheim: SOFT-29/AC12
#[test]
fn frame_is_skipped_when_the_user_interface_holds_every_target_texture() {
    let mut rig = rig(Mode::Good);
    let _held: Vec<Frame> = (0..POOL_SIZE).map(|_| rig.frame()).collect();

    assert_eq!(rig.tick(), Tick::Skipped);
}

// nornheim: SOFT-29/AC11
#[test]
fn texture_handed_back_is_drawn_into_again() {
    let mut rig = rig(Mode::Good);
    let mut held: Vec<Frame> = (0..POOL_SIZE).map(|_| rig.frame()).collect();
    rig.tick();

    rig.returns.send(held.remove(0).texture).unwrap();

    assert_eq!(rig.tick(), Tick::Drawn);
}

// nornheim: SOFT-29/AC11
#[test]
fn frames_go_round_three_textures_however_many_are_drawn() {
    let mut rig = rig(Mode::Good);
    let mut shown: Option<Frame> = None;

    for _ in 0..20 {
        let frame = rig.frame();
        // The user interface shows the new frame and hands back the one it
        // replaces.
        if let Some(replaced) = shown.replace(frame) {
            rig.returns.send(replaced.texture).unwrap();
        }
    }

    assert!(
        rig.scheduler.targets_created() <= POOL_SIZE,
        "{} textures were made",
        rig.scheduler.targets_created()
    );
}

// nornheim: SOFT-29/AC13
#[test]
fn frame_after_the_area_changes_size_has_the_new_size() {
    let mut rig = rig(Mode::Good);
    rig.frame();

    rig.scheduler.set_surface(Some(SurfaceSize {
        width: 100,
        height: 30,
        scale: 1.0,
    }));
    let frame = rig.frame();

    assert_eq!((frame.texture.width(), frame.texture.height()), (100, 30));
}

// nornheim: SOFT-29/AC13
#[test]
fn texture_of_the_old_size_handed_back_after_a_resize_is_not_drawn_into_again() {
    let mut rig = rig(Mode::Good);
    let old = rig.frame();
    rig.scheduler.set_surface(Some(SurfaceSize {
        width: 100,
        height: 30,
        scale: 1.0,
    }));
    rig.returns.send(old.texture).unwrap();

    let sizes: Vec<u32> = (0..POOL_SIZE)
        .map(|_| rig.frame().texture.width())
        .collect();

    assert_eq!(sizes, [100; POOL_SIZE]);
}

// The visualizer's calls

// nornheim: SOFT-29/AC3
#[test]
fn parameter_change_shows_in_the_next_frame() {
    let mut rig = rig(Mode::Good);

    rig.scheduler
        .set_param(PARAM_BRIGHTNESS, ParamValue::Number(2.0));
    let frame = rig.frame();

    // Half level at double brightness.
    assert!(near(rig.red_and_alpha(&frame).0, 255));
}

// nornheim: SOFT-29/AC3
#[test]
fn track_change_reaches_the_visualizer_before_the_next_frame() {
    let mut rig = rig(Mode::Good);

    rig.scheduler.track_changed(&TrackInfo {
        title: Some("So What".into()),
        artist: None,
        album: None,
        duration_seconds: None,
    });
    let frame = rig.frame();

    let expected = (alpha_after(1) * 255.0).round() as u8;
    assert!(near(rig.red_and_alpha(&frame).1, expected));
}

// nornheim: SOFT-29/AC10
#[test]
fn selecting_another_visualizer_has_the_new_one_draw_the_next_frame() {
    let mut rig = rig(Mode::Good);
    rig.frame();

    rig.scheduler
        .select(Some(spec(&rig.runtime, Mode::Good, 0.5)));
    let frame = rig.frame();

    // Half level at half brightness.
    assert!(near(rig.red_and_alpha(&frame).0, 64));
}

// nornheim: SOFT-29/AC3
#[test]
fn visualizer_selected_before_there_is_an_area_starts_when_there_is_one() {
    let mut rig = rig(Mode::Good);
    rig.scheduler.set_surface(None);
    rig.scheduler
        .select(Some(spec(&rig.runtime, Mode::Good, 1.0)));
    rig.events.try_iter().count();

    rig.scheduler.set_surface(Some(SURFACE));

    assert_eq!(rig.events.try_recv(), Ok(Event::Started));
}

// nornheim: SOFT-28/AC9
#[test]
fn visualizer_that_traps_is_reported_as_stopped_with_the_reason() {
    let mut rig = rig(Mode::Trap);
    rig.events.try_iter().count();

    rig.tick();

    assert!(
        matches!(
            rig.events.try_recv(),
            Ok(Event::Stopped(StopReason::Trapped(_)))
        ),
        "no such event"
    );
}

// nornheim: SOFT-28/AC9
#[test]
fn scheduler_whose_visualizer_was_stopped_draws_nothing_more() {
    let mut rig = rig(Mode::Trap);
    rig.tick();

    assert_eq!(rig.tick(), Tick::Idle);
}

// The thread

// nornheim: SOFT-29/AC3
#[test]
fn visualizer_is_called_on_the_visualization_thread() {
    let (device, queue) = device();
    let runtime = runtime();
    let (host, channels) = VisualizationHost::start(Arc::clone(&runtime), device, queue);
    let audio = Level::new(0.5);
    host.send(Command::Audio(Some(Box::new(audio.clone()))));
    host.send(Command::Surface(Some(SURFACE)));
    host.send(Command::Select(Some(Box::new(spec(
        &runtime,
        Mode::Good,
        1.0,
    )))));

    // Audio is asked for on the thread that calls the visualizer.
    let _frame = channels
        .frames
        .recv_timeout(Duration::from_secs(30))
        .unwrap();

    assert_eq!(audio.asked_on.lock().unwrap().as_deref(), Some(THREAD_NAME));
}

// nornheim: SOFT-29/AC15
#[test]
fn thread_hands_over_frames_at_the_pace_it_is_given() {
    let (device, queue) = device();
    let runtime = runtime();
    let (host, channels) = VisualizationHost::start(Arc::clone(&runtime), device, queue);
    host.send(Command::Pace {
        refresh_hz: 20.0,
        cap_hz: 60.0,
    });
    host.send(Command::Surface(Some(SURFACE)));
    host.send(Command::Select(Some(Box::new(spec(
        &runtime,
        Mode::Good,
        1.0,
    )))));
    let first = channels
        .frames
        .recv_timeout(Duration::from_secs(30))
        .unwrap();
    let started = Instant::now();
    channels.returns.send(first.texture).unwrap();

    // Ten more frames at twenty a second take half a second.
    for _ in 0..10 {
        let frame = channels
            .frames
            .recv_timeout(Duration::from_secs(30))
            .unwrap();
        channels.returns.send(frame.texture).unwrap();
    }

    let taken = started.elapsed();
    assert!(
        taken >= Duration::from_millis(450) && taken < Duration::from_millis(1500),
        "ten frames took {taken:?}"
    );
}

// nornheim: SOFT-156, SOFT-37/AC6
#[test]
fn frames_continue_while_surface_changes_keep_arriving() {
    let (device, queue) = device();
    let runtime = runtime();
    let (host, channels) = VisualizationHost::start(Arc::clone(&runtime), device, queue);
    host.send(Command::Surface(Some(SURFACE)));
    host.send(Command::Select(Some(Box::new(spec(
        &runtime,
        Mode::Good,
        1.0,
    )))));
    let first = channels
        .frames
        .recv_timeout(Duration::from_secs(30))
        .unwrap();
    channels.returns.send(first.texture).unwrap();

    let surface = |number: u32| {
        Command::Surface(Some(SurfaceSize {
            width: SURFACE.width + 16 * (number % 2),
            height: SURFACE.height,
            scale: 1.0,
        }))
    };
    for number in 0..1_000 {
        host.send(surface(number));
    }
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sending = host.sender().unwrap();
    let producer_stop = Arc::clone(&stop);
    let producer = std::thread::spawn(move || {
        let mut number = 1_000;
        while !producer_stop.load(std::sync::atomic::Ordering::Relaxed) {
            if sending.send(surface(number)).is_err() {
                return;
            }
            number += 1;
            std::thread::sleep(Duration::from_millis(1));
        }
    });

    let frame = channels.frames.recv_timeout(Duration::from_secs(2));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    producer.join().unwrap();

    let frame = frame.expect("no frame while surface changes kept arriving");
    channels.returns.send(frame.texture).unwrap();
}
