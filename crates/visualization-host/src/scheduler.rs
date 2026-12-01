//! What the visualization thread does: once per display frame, turn the
//! audio heard at that moment into an audio frame and have the visualizer
//! draw it.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use softaux_audio_engine::tap::TapReader;
use softaux_plugin_host::bindings::types::{ParamValue, TrackInfo};
use softaux_plugin_host::sandbox::{InstanceConfig, PluginRuntime};
use wasmtime::component::Component;

use crate::analysis::{Analyzer, WINDOW};
use crate::gpu::GpuState;
use crate::supervisor::{Budgets, FrameOutcome, StopReason, Supervised};
use crate::target::{Frame, SurfaceSize, TARGET_FORMAT_FOR_PLUGINS, TargetPool};
use crate::visualizer::{FrameInfo, SurfaceInfo, Visualizer, VisualizerTimes};

/// The most frames a second drawn, whatever the display's rate, unless the
/// listener sets another.
pub const DEFAULT_FRAME_CAP: f64 = 60.0;

/// The time from one frame to the next: the display's refresh interval, or
/// the cap's when the display is faster. A display whose rate is not known
/// is taken to run at the cap.
pub fn frame_interval(refresh_hz: f64, cap_hz: f64) -> Duration {
    let cap = if cap_hz > 0.0 {
        cap_hz
    } else {
        DEFAULT_FRAME_CAP
    };
    let rate = if refresh_hz > 0.0 {
        refresh_hz.min(cap)
    } else {
        cap
    };
    Duration::from_secs_f64(1.0 / rate)
}

/// Audio as it is heard.
pub struct AudioWindow {
    /// The latest frames, the channels of each frame next to each other.
    pub samples: Vec<f32>,
    pub channels: usize,
    pub sample_rate: u32,
}

/// Where the visualization thread gets audio from.
pub trait AudioSource: Send {
    /// The frames that end with the one heard at `moment`.
    fn window(&mut self, moment: Instant) -> Option<AudioWindow>;
}

/// The engine's analysis tap: a copy of what is being played, with the
/// time each part of it is heard.
pub struct TapAudio(pub TapReader);

impl AudioSource for TapAudio {
    fn window(&mut self, moment: Instant) -> Option<AudioWindow> {
        let slice = self.0.read_heard_at(moment, WINDOW)?;
        Some(AudioWindow {
            samples: slice.samples,
            channels: self.0.channels(),
            sample_rate: self.0.sample_rate(),
        })
    }
}

/// A visualizer to run.
pub struct VisualizerSpec {
    pub component: Component,
    pub config: InstanceConfig,
    /// The current value of every parameter, in manifest order.
    pub params: Vec<ParamValue>,
    /// Bytes of GPU memory it may use.
    pub gpu_memory: u64,
    pub times: VisualizerTimes,
    pub budgets: Budgets,
}

/// What the visualization thread reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The selected visualizer is running.
    Started,
    /// The selected visualizer could not be started.
    StartFailed(String),
    /// The visualizer was stopped, and why.
    Stopped(StopReason),
}

/// What became of a tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tick {
    /// It is not time for the next frame yet.
    NotDue,
    /// There is nothing to draw: no visualizer, no area, or the area is
    /// not shown.
    Idle,
    /// No target texture was free. What is on screen stays.
    Skipped,
    /// The visualizer was over budget and this frame was given up.
    Dropped,
    Drawn,
    /// The visualizer was stopped in this tick.
    Stopped,
}

/// The state of the visualization thread, and one step of its work.
pub struct Scheduler {
    runtime: Arc<PluginRuntime>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    frames: Sender<Frame>,
    returns: Receiver<wgpu::Texture>,
    events: Sender<Event>,
    audio: Option<Box<dyn AudioSource>>,
    analyzer: Analyzer,
    /// The visualizer selected and not started yet: it is started when
    /// there is an area to tell it the size of.
    waiting: Option<VisualizerSpec>,
    running: Option<Supervised>,
    started: Instant,
    last_frame: Option<Instant>,
    surface: Option<SurfaceSize>,
    visible: bool,
    pool: Option<TargetPool>,
    interval: Duration,
    refresh_hz: f64,
    cap_hz: f64,
    due: Option<Instant>,
    playing: bool,
    position: Duration,
    /// When the position was given, to carry it forward between updates.
    position_at: Instant,
}

impl Scheduler {
    /// A scheduler that draws on `device`. Finished frames go out through
    /// `frames`; the textures they replace come back through `returns`.
    pub fn new(
        runtime: Arc<PluginRuntime>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        frames: Sender<Frame>,
        returns: Receiver<wgpu::Texture>,
        events: Sender<Event>,
    ) -> Self {
        let now = Instant::now();
        Self {
            runtime,
            device,
            queue,
            frames,
            returns,
            events,
            audio: None,
            analyzer: Analyzer::new(),
            waiting: None,
            running: None,
            started: now,
            last_frame: None,
            surface: None,
            visible: true,
            pool: None,
            interval: frame_interval(0.0, DEFAULT_FRAME_CAP),
            refresh_hz: 0.0,
            cap_hz: DEFAULT_FRAME_CAP,
            due: None,
            playing: false,
            position: Duration::ZERO,
            position_at: now,
        }
    }

    fn surface_info(surface: SurfaceSize) -> SurfaceInfo {
        SurfaceInfo {
            width: surface.width,
            height: surface.height,
            scale: surface.scale,
            format: TARGET_FORMAT_FOR_PLUGINS,
        }
    }

    fn report(&self, event: Event) {
        let _ = self.events.send(event);
    }

    /// Starts the visualizer that is waiting, if there is an area for it.
    fn start_waiting(&mut self) {
        // Without an area the visualizer goes on waiting.
        let Some(surface) = self.surface else {
            return;
        };
        let Some(spec) = self.waiting.take() else {
            return;
        };
        let started = Visualizer::start(
            &self.runtime,
            &spec.component,
            spec.config,
            GpuState::new(self.device.clone(), self.queue.clone(), spec.gpu_memory),
            Self::surface_info(surface),
            &spec.params,
            spec.times,
        );
        match started {
            Ok(visualizer) => {
                self.running = Some(Supervised::new(
                    visualizer,
                    self.device.clone(),
                    self.queue.clone(),
                    spec.budgets,
                ));
                self.started = Instant::now();
                self.last_frame = None;
                self.due = None;
                self.report(Event::Started);
            }
            Err(error) => self.report(Event::StartFailed(error.to_string())),
        }
    }

    /// Chooses the visualizer that draws, or none. The one that was
    /// running is retired: its instance is dropped, and with it everything
    /// it made on the GPU.
    pub fn select(&mut self, spec: Option<VisualizerSpec>) {
        self.running = None;
        self.waiting = spec;
        self.start_waiting();
    }

    /// The area visualizations are shown in has this size now, or there is
    /// no area. For a new size the target textures are replaced and the
    /// visualizer is told.
    pub fn set_surface(&mut self, surface: Option<SurfaceSize>) {
        if self.surface == surface {
            return;
        }
        self.surface = surface;
        let Some(surface) = surface else {
            self.pool = None;
            return;
        };
        self.pool = Some(TargetPool::new(
            self.device.clone(),
            surface.width,
            surface.height,
        ));
        if let Some(running) = &mut self.running
            && let Some(visualizer) = running.visualizer_mut()
            && let Err(error) = visualizer.resize(Self::surface_info(surface))
        {
            self.running = None;
            self.report(Event::Stopped(StopReason::Trapped(error.to_string())));
        }
        self.start_waiting();
    }

    /// Whether the area is shown: not hidden, covered or minimized. Nothing
    /// is drawn while it is not.
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if !visible {
            self.due = None;
        }
    }

    pub fn set_audio(&mut self, audio: Option<Box<dyn AudioSource>>) {
        self.audio = audio;
    }

    /// What playback is doing, for the `frame-info` of the frames to come.
    pub fn set_playback(&mut self, playing: bool, position: Duration) {
        self.playing = playing;
        self.position = position;
        self.position_at = Instant::now();
    }

    /// The display's refresh rate, and the most frames a second to draw.
    pub fn set_pace(&mut self, refresh_hz: f64, cap_hz: f64) {
        self.refresh_hz = refresh_hz;
        self.cap_hz = cap_hz;
        self.interval = frame_interval(refresh_hz, cap_hz);
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Passes a parameter change to the visualizer.
    pub fn set_param(&mut self, param: u32, value: ParamValue) {
        self.call(|visualizer| visualizer.set_param(param, value));
    }

    /// Tells the visualizer another track is playing.
    pub fn track_changed(&mut self, track: &TrackInfo) {
        self.call(|visualizer| visualizer.track_changed(track));
    }

    /// Makes one of the visualizer's control calls. A plugin that fails in
    /// it is stopped.
    fn call(
        &mut self,
        call: impl FnOnce(&mut Visualizer) -> Result<(), softaux_plugin_host::sandbox::Failure>,
    ) {
        let Some(running) = &mut self.running else {
            return;
        };
        let Some(visualizer) = running.visualizer_mut() else {
            return;
        };
        if let Err(failure) = call(visualizer) {
            let reason = running.stop(StopReason::Trapped(failure.to_string()));
            self.running = None;
            self.report(Event::Stopped(reason));
        }
    }

    /// How many target textures have been made for the current size.
    pub fn targets_created(&self) -> usize {
        self.pool.as_ref().map_or(0, TargetPool::created)
    }

    /// When the next frame is due, while there is something to draw.
    pub fn next_due(&self) -> Option<Instant> {
        (self.running.is_some() && self.visible && self.surface.is_some())
            .then(|| self.due.unwrap_or_else(Instant::now))
    }

    /// Does what is to be done at `now`: draws a frame when one is due.
    pub fn tick(&mut self, now: Instant) -> Tick {
        // Textures the user interface has done with are taken back whether
        // or not a frame is drawn.
        if let Some(pool) = &mut self.pool {
            for texture in self.returns.try_iter() {
                pool.give_back(texture);
            }
        }
        let (Some(running), Some(pool), true) = (&mut self.running, &mut self.pool, self.visible)
        else {
            return Tick::Idle;
        };
        if self.due.is_some_and(|due| now < due) {
            return Tick::NotDue;
        }
        // The next frame keeps the pace when this one is on time, and
        // starts from now when it is late.
        self.due = Some(
            self.due
                .map(|due| due + self.interval)
                .filter(|next| *next > now)
                .unwrap_or(now + self.interval),
        );

        let Some(target) = pool.acquire() else {
            return Tick::Skipped;
        };
        let window = self.audio.as_mut().and_then(|audio| audio.window(now));
        let audio = match &window {
            Some(window) => {
                self.analyzer
                    .frame(&window.samples, window.channels, window.sample_rate)
            }
            // Nothing is playing: the visualizer is shown silence.
            None => self.analyzer.frame(&[], 2, 48_000),
        };
        let position = if self.playing {
            self.position + now.saturating_duration_since(self.position_at)
        } else {
            self.position
        };
        let info = FrameInfo {
            time: now.saturating_duration_since(self.started).as_secs_f64(),
            delta: self.last_frame.map_or(0.0, |last| {
                now.saturating_duration_since(last).as_secs_f64()
            }),
            playing: self.playing,
            position_seconds: position.as_secs_f64(),
        };
        self.last_frame = Some(now);

        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        match running.frame(info, &audio, view) {
            FrameOutcome::Drawn { .. } => {
                let (width, height) = (target.width(), target.height());
                let sent = self.frames.send(Frame {
                    texture: target,
                    width,
                    height,
                });
                // Nobody takes frames any more: the texture stays here.
                if let Err(unsent) = sent {
                    pool.give_back(unsent.0.texture);
                }
                Tick::Drawn
            }
            FrameOutcome::Dropped => {
                pool.give_back(target);
                Tick::Dropped
            }
            FrameOutcome::Stopped(reason) => {
                pool.give_back(target);
                self.running = None;
                self.report(Event::Stopped(reason));
                Tick::Stopped
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // nornheim: SOFT-29/AC15
    #[test]
    fn display_slower_than_the_cap_sets_the_pace() {
        assert_eq!(frame_interval(50.0, 60.0), Duration::from_millis(20));
    }

    // nornheim: SOFT-29/AC15
    #[test]
    fn display_faster_than_the_cap_is_paced_at_the_cap() {
        assert_eq!(
            frame_interval(144.0, 60.0),
            Duration::from_secs_f64(1.0 / 60.0)
        );
    }

    // nornheim: SOFT-29/AC15
    #[test]
    fn display_of_unknown_rate_is_paced_at_the_cap() {
        assert_eq!(
            frame_interval(0.0, 30.0),
            Duration::from_secs_f64(1.0 / 30.0)
        );
    }
}
