//! Keeping a visualizer within its budgets, and stopping one that does not
//! behave.
//!
//! A visualizer may be slow or hostile. It runs on its own thread, in a
//! sandbox, with a GPU memory budget, so the music and the rest of the
//! interface go on regardless. What is decided here is what happens to the
//! visualizer itself: frames are dropped while it is over budget, and it is
//! stopped, with the reason, when it stays over budget, traps, hangs, or
//! keeps making calls that are not valid.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use softaux_plugin_host::sandbox::Failure;

use crate::gpu::GpuError;
use crate::visualizer::{AudioFrame, FrameInfo, Visualizer};

/// What a visualizer may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Budgets {
    /// Time on the visualization thread for one `frame` call.
    pub cpu_per_frame: Duration,
    /// Time the GPU may take to finish what one frame submitted.
    pub gpu_per_frame: Duration,
    /// How many frames in a row may be over budget before the visualizer
    /// is stopped.
    pub sustained_overruns: u32,
    /// How many frames in a row may make calls that are not valid before
    /// the visualizer is stopped.
    pub sustained_invalid_frames: u32,
}

impl Default for Budgets {
    fn default() -> Self {
        Self {
            // Half a frame at 60 Hz each, leaving the other half to the
            // user interface.
            cpu_per_frame: Duration::from_millis(8),
            gpu_per_frame: Duration::from_millis(8),
            sustained_overruns: 30,
            sustained_invalid_frames: 60,
        }
    }
}

/// Why a visualizer was stopped.
#[derive(Debug, Clone, PartialEq)]
pub enum StopReason {
    /// The plugin trapped.
    Trapped(String),
    /// A call ran past its time limit.
    TimeLimit(Duration),
    /// The plugin asked for more memory than it may have.
    MemoryLimit(String),
    /// The plugin stayed over its time budget. The times are those of the
    /// last frame measured.
    OverBudget { cpu: Duration, gpu: Duration },
    /// The plugin kept making calls that are not valid. The call is the
    /// latest of them.
    ValidationErrors(GpuError),
}

/// How many times its budget the GPU is waited for at the end of a frame.
const GPU_WAIT_BUDGETS: u32 = 4;

/// What became of a frame.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameOutcome {
    /// The plugin drew it. `cpu` is how long the call took.
    Drawn { cpu: Duration },
    /// It was not drawn, because the frame before it was over budget. What
    /// was on screen stays.
    Dropped,
    /// The visualizer is stopped.
    Stopped(StopReason),
}

/// A visualizer and the watch kept on it.
pub struct Supervised {
    /// The instance, until it is stopped. Dropping it frees everything it
    /// made on the GPU.
    visualizer: Option<Visualizer>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    budgets: Budgets,
    stopped: Option<StopReason>,
    overruns: u32,
    invalid_frames: u32,
    /// How long the last frame drawn took on this thread, until it has been
    /// held against the budget.
    cpu_unjudged: Option<Duration>,
    last_cpu: Duration,
    /// How long the GPU took over the last frame it has finished, in
    /// microseconds plus one. Zero while there is nothing new.
    gpu_micros: Arc<AtomicU64>,
    last_gpu: Duration,
}

impl Supervised {
    pub fn new(
        visualizer: Visualizer,
        device: wgpu::Device,
        queue: wgpu::Queue,
        budgets: Budgets,
    ) -> Self {
        Self {
            visualizer: Some(visualizer),
            device,
            queue,
            budgets,
            stopped: None,
            overruns: 0,
            invalid_frames: 0,
            cpu_unjudged: None,
            last_cpu: Duration::ZERO,
            gpu_micros: Arc::new(AtomicU64::new(0)),
            last_gpu: Duration::ZERO,
        }
    }

    /// The visualizer, while it runs: for its other calls.
    pub fn visualizer_mut(&mut self) -> Option<&mut Visualizer> {
        self.visualizer.as_mut()
    }

    /// Why the visualizer was stopped, once it has been.
    pub fn stopped(&self) -> Option<&StopReason> {
        self.stopped.as_ref()
    }

    /// Bytes of GPU memory attributed to the visualizer. Nothing is, once
    /// it is stopped.
    pub fn gpu_memory_used(&mut self) -> u64 {
        self.visualizer
            .as_mut()
            .map_or(0, |visualizer| visualizer.gpu().memory_used())
    }

    /// How long the last frame drawn took on the visualization thread.
    pub fn last_cpu_time(&self) -> Duration {
        self.last_cpu
    }

    /// How long the GPU took over the last frame it is known to have
    /// finished. Work the user interface submitted in the meantime counts
    /// towards it: the queue is shared.
    pub fn last_gpu_time(&self) -> Duration {
        self.last_gpu
    }

    /// Stops the visualizer for a reason of the host's own, such as the
    /// listener choosing another.
    pub fn stop(&mut self, reason: StopReason) -> StopReason {
        self.visualizer = None;
        self.stopped.get_or_insert(reason).clone()
    }

    fn failed(&mut self, failure: Failure) -> StopReason {
        let reason = match failure {
            Failure::TimeLimit { limit } => StopReason::TimeLimit(limit),
            memory
            @ (Failure::MemoryLimit { .. } | Failure::MemoryGrowthWhileProcessing { .. }) => {
                StopReason::MemoryLimit(memory.to_string())
            }
            other => StopReason::Trapped(other.to_string()),
        };
        self.stop(reason)
    }

    /// Holds the last frame's times against the budget. Returns whether
    /// the frame was over.
    fn over_budget(&mut self) -> bool {
        // Lets the device report work that has finished.
        let _ = self.device.poll(wgpu::PollType::Poll);
        let mut over = false;
        if let Some(cpu) = self.cpu_unjudged.take() {
            over |= cpu > self.budgets.cpu_per_frame;
        }
        let gpu = self.gpu_micros.swap(0, Relaxed);
        if gpu > 0 {
            self.last_gpu = Duration::from_micros(gpu - 1);
            over |= self.last_gpu > self.budgets.gpu_per_frame;
        }
        over
    }

    /// Has the visualizer draw a frame into `target`, unless it is stopped
    /// or the frame is to be dropped.
    pub fn frame(
        &mut self,
        info: FrameInfo,
        audio: &AudioFrame,
        target: wgpu::TextureView,
    ) -> FrameOutcome {
        if let Some(reason) = &self.stopped {
            return FrameOutcome::Stopped(reason.clone());
        }
        if self.over_budget() {
            self.overruns += 1;
            if self.overruns >= self.budgets.sustained_overruns {
                let reason = StopReason::OverBudget {
                    cpu: self.last_cpu,
                    gpu: self.last_gpu,
                };
                return FrameOutcome::Stopped(self.stop(reason));
            }
            // The visualizer is behind: this frame is given up, so that it
            // has the time to catch up.
            return FrameOutcome::Dropped;
        }
        let Some(visualizer) = &mut self.visualizer else {
            return FrameOutcome::Dropped;
        };

        let started = Instant::now();
        let result = visualizer.frame(info, audio, target);
        let cpu = started.elapsed();
        if let Err(failure) = result {
            return FrameOutcome::Stopped(self.failed(failure));
        }
        self.last_cpu = cpu;
        self.cpu_unjudged = Some(cpu);
        if cpu <= self.budgets.cpu_per_frame {
            self.overruns = 0;
        }

        // The GPU's time: from now until it has finished what was submitted.
        let submitted = Instant::now();
        let finished = Arc::clone(&self.gpu_micros);
        self.queue.on_submitted_work_done(move || {
            let micros = u64::try_from(submitted.elapsed().as_micros()).unwrap_or(u64::MAX - 1);
            finished.store(micros + 1, Relaxed);
        });
        // The GPU is waited for here, for no longer than a frame over
        // budget several times could take. Left to the next frame's look at
        // the device, every frame would seem to have taken the whole time
        // between two frames, be judged over budget, and cost the frame
        // after it. A frame that takes longer than this is noticed when it
        // does finish.
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(self.budgets.gpu_per_frame * GPU_WAIT_BUDGETS),
        });

        let invalid = visualizer.gpu().take_error_count() > 0;
        if invalid {
            visualizer.diagnostics().count_invalid_frame();
        }
        let gpu = visualizer.gpu();
        if invalid {
            self.invalid_frames += 1;
            if self.invalid_frames >= self.budgets.sustained_invalid_frames {
                let latest = gpu.recent_errors().last().cloned().unwrap_or(GpuError {
                    call: "unknown",
                    message: String::new(),
                });
                return FrameOutcome::Stopped(self.stop(StopReason::ValidationErrors(latest)));
            }
        } else {
            self.invalid_frames = 0;
        }
        visualizer.diagnostics().record_call(cpu);
        FrameOutcome::Drawn { cpu }
    }
}
