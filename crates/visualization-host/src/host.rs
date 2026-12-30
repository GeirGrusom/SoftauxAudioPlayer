//! The visualization thread.
//!
//! Visualizers run here and nowhere else: `init`, `resize`,
//! `track-changed`, `set-param` and `frame` are all called on this thread.
//! It takes nothing from the audio path but a copy of what is played, so a
//! slow visualizer drops frames and never causes an audible glitch.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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

/// The Visualization Host. Dropping it ends the visualization thread.
pub struct VisualizationHost {
    commands: Option<Sender<Command>>,
    thread: Option<JoinHandle<()>>,
    /// Set when the host is dropped. Others may still hold senders of
    /// commands, so the channel closing cannot be what ends the thread.
    stopping: Arc<AtomicBool>,
}

/// What comes out of the Visualization Host, and what goes back to it.
pub struct Channels {
    /// Finished frames, each to be shown in place of the one before.
    pub frames: Receiver<Frame>,
    /// Where the textures of frames that have been replaced go back.
    pub returns: Sender<wgpu::Texture>,
    pub events: Receiver<Event>,
}

/// Applies one command to the scheduler. The thread coalesces surface
/// changes before calling this.
fn apply_command(scheduler: &mut Scheduler, command: Command) {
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
}

impl VisualizationHost {
    /// Starts the visualization thread, drawing on the application's
    /// device.
    pub fn start(
        runtime: Arc<PluginRuntime>,
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) -> (Self, Channels) {
        let (commands, inbox) = mpsc::channel::<Command>();
        let (frames_in, frames) = mpsc::channel();
        let (returns, returns_out) = mpsc::channel();
        let (events_in, events) = mpsc::channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopping);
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
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    // Take in what is asked before the next frame, but
                    // coalesce surface changes and do not let a full inbox
                    // postpone a frame that is due.
                    let mut deferred_surface = None;
                    while let Some(command) = next {
                        match command {
                            Command::Surface(surface) => deferred_surface = Some(surface),
                            command => {
                                if let Some(surface) = deferred_surface.take() {
                                    scheduler.set_surface(surface);
                                }
                                apply_command(&mut scheduler, command);
                            }
                        }
                        if scheduler.next_due().is_none_or(|due| due <= Instant::now()) {
                            break;
                        }
                        next = inbox.try_recv().ok();
                    }
                    if let Some(surface) = deferred_surface {
                        scheduler.set_surface(surface);
                    }
                    scheduler.tick(Instant::now());
                }
            })
            .ok();
        (
            Self {
                commands: Some(commands),
                thread,
                stopping,
            },
            Channels {
                frames,
                returns,
                events,
            },
        )
    }

    /// A sender of commands, for another thread to tell the host with.
    pub fn sender(&self) -> Option<Sender<Command>> {
        self.commands.clone()
    }

    /// Whether the visualization thread is still running. This is false if
    /// it could not be spawned or has ended, including by panicking.
    pub fn is_running(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
    }

    pub fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }
}

impl Drop for VisualizationHost {
    fn drop(&mut self) {
        // The thread ends, which retires its visualizer. A command wakes
        // it if it is waiting.
        self.stopping.store(true, Ordering::SeqCst);
        if let Some(commands) = self.commands.take() {
            let _ = commands.send(Command::Visible(false));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
