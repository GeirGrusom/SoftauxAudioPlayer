//! The visualization thread.
//!
//! Visualizers run here and nowhere else: `init`, `resize`,
//! `track-changed`, `set-param` and `frame` are all called on this thread.
//! It takes nothing from the audio path but a copy of what is played, so a
//! slow visualizer drops frames and never causes an audible glitch.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use softaux_plugin_host::bindings::types::{ParamValue, TrackInfo};
use softaux_plugin_host::sandbox::PluginRuntime;

use crate::scheduler::{AudioSource, Event, Scheduler, VisualizerSpec};
use crate::target::{Frame, SurfaceSize};

/// The name of the visualization thread.
pub const THREAD_NAME: &str = "visualization";

/// How long the thread waits for something to do while there is nothing to
/// draw.
const IDLE_WAIT: Duration = Duration::from_millis(100);

/// What the visualization thread is told.
pub enum Command {
    /// Choose the visualizer that draws, or none.
    Select(Option<Box<VisualizerSpec>>),
    SetParam(u32, ParamValue),
    TrackChanged(TrackInfo),
    /// The area visualizations are shown in, or that there is none.
    Surface(Option<SurfaceSize>),
    /// Whether the area is shown: not hidden, covered or minimized.
    Visible(bool),
    Audio(Option<Box<dyn AudioSource>>),
    Playback {
        playing: bool,
        position: Duration,
    },
    /// The display's refresh rate and the most frames a second to draw.
    Pace {
        refresh_hz: f64,
        cap_hz: f64,
    },
}

/// What the rest of the player holds of the Visualization Host.
pub struct VisualizationHost {
    commands: Option<Sender<Command>>,
    thread: Option<JoinHandle<()>>,
    /// Finished frames, each to be shown in place of the one before.
    pub frames: Receiver<Frame>,
    /// Where the textures of frames that have been replaced go back.
    pub returns: Sender<wgpu::Texture>,
    pub events: Receiver<Event>,
}

impl VisualizationHost {
    /// Starts the visualization thread, drawing on the application's
    /// device.
    pub fn start(runtime: Arc<PluginRuntime>, device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let (commands, inbox) = mpsc::channel::<Command>();
        let (frames_in, frames) = mpsc::channel();
        let (returns, returns_out) = mpsc::channel();
        let (events_in, events) = mpsc::channel();
        let thread = thread::Builder::new()
            .name(THREAD_NAME.into())
            .spawn(move || {
                let mut scheduler =
                    Scheduler::new(runtime, device, queue, frames_in, returns_out, events_in);
                loop {
                    let wait = scheduler.next_due().map_or(IDLE_WAIT, |due| {
                        due.saturating_duration_since(Instant::now())
                    });
                    let mut next = match inbox.recv_timeout(wait) {
                        Ok(command) => Some(command),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => return,
                    };
                    // Everything asked for is taken in before the next
                    // frame is drawn.
                    while let Some(command) = next {
                        match command {
                            Command::Select(spec) => scheduler.select(spec.map(|spec| *spec)),
                            Command::SetParam(param, value) => scheduler.set_param(param, value),
                            Command::TrackChanged(track) => scheduler.track_changed(&track),
                            Command::Surface(surface) => scheduler.set_surface(surface),
                            Command::Visible(visible) => scheduler.set_visible(visible),
                            Command::Audio(audio) => scheduler.set_audio(audio),
                            Command::Playback { playing, position } => {
                                scheduler.set_playback(playing, position);
                            }
                            Command::Pace { refresh_hz, cap_hz } => {
                                scheduler.set_pace(refresh_hz, cap_hz);
                            }
                        }
                        next = inbox.try_recv().ok();
                    }
                    scheduler.tick(Instant::now());
                }
            })
            .ok();
        Self {
            commands: Some(commands),
            thread,
            frames,
            returns,
            events,
        }
    }

    pub fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }
}

impl Drop for VisualizationHost {
    fn drop(&mut self) {
        // Closing the channel ends the thread, which retires its visualizer.
        self.commands = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
