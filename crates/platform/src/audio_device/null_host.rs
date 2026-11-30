//! An output that plays to nobody.
//!
//! It takes audio from its callback at the pace a real device would and
//! throws it away. It is what the player runs on when asked to make no
//! sound, and what its tests run on where there is no audio device.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::{
    AudioHost, CallbackTiming, DeviceChoice, DeviceError, DeviceInfo, MakeCallback, OutputBuffer,
    OutputFormat, OutputStream, SampleFormat, StreamCallbacks,
};

const FORMAT: OutputFormat = OutputFormat {
    sample_rate: 48_000,
    channels: 2,
    sample_format: SampleFormat::F32,
};

/// Frames taken per callback: ten milliseconds.
const BLOCK_FRAMES: usize = 480;

pub(super) struct NullHost {
    /// Where what the device takes is kept, when it is kept.
    pub record: Option<Recording>,
}

/// What a recording device has taken, as interleaved samples at
/// [`RECORDING_FORMAT`]. It is for tests of the whole player: they read
/// here what a listener would have heard.
#[derive(Debug, Clone, Default)]
pub struct Recording {
    samples: Arc<Mutex<Vec<f32>>>,
}

impl Recording {
    /// Samples taken so far.
    pub fn len(&self) -> usize {
        self.samples.lock().map_or(0, |samples| samples.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The samples taken from `from` on, counted in samples.
    pub fn from(&self, from: usize) -> Vec<f32> {
        self.samples
            .lock()
            .map(|samples| samples.get(from..).unwrap_or_default().to_vec())
            .unwrap_or_default()
    }

    fn take_in(&self, block: &[f32]) {
        if let Ok(mut samples) = self.samples.lock() {
            samples.extend_from_slice(block);
        }
    }
}

/// The format the recording device runs at.
pub const RECORDING_FORMAT: OutputFormat = FORMAT;

struct NullStream {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl OutputStream for NullStream {
    fn format(&self) -> OutputFormat {
        FORMAT
    }
}

impl Drop for NullStream {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl AudioHost for NullHost {
    fn backend(&self) -> String {
        "none".into()
    }

    fn output_devices(&self) -> Result<Vec<DeviceInfo>, DeviceError> {
        Ok(vec![DeviceInfo {
            id: "null".into(),
            name: "No sound".into(),
            is_default: true,
        }])
    }

    fn open_output(
        &self,
        _choice: &DeviceChoice,
        make_callback: MakeCallback,
    ) -> Result<Box<dyn OutputStream>, DeviceError> {
        let StreamCallbacks { mut render, .. } = make_callback(FORMAT);
        let stop = Arc::new(AtomicBool::new(false));
        let record = self.record.clone();
        let thread = {
            let stop = Arc::clone(&stop);
            thread::Builder::new()
                .name("null-output".into())
                .spawn(move || {
                    let block = Duration::from_micros(
                        BLOCK_FRAMES as u64 * 1_000_000 / u64::from(FORMAT.sample_rate),
                    );
                    let mut buffer = vec![0.0f32; BLOCK_FRAMES * usize::from(FORMAT.channels)];
                    let mut due = Instant::now();
                    while !stop.load(Relaxed) {
                        render.render(
                            OutputBuffer::F32(&mut buffer),
                            CallbackTiming {
                                at: Instant::now(),
                                until_heard: Some(Duration::ZERO),
                            },
                        );
                        // This thread stands in for a device, and keeping
                        // what it took is the device's side of the callback.
                        if let Some(record) = &record {
                            record.take_in(&buffer);
                        }
                        // Paced by the clock, not by how long a block took.
                        due += block;
                        thread::sleep(due.saturating_duration_since(Instant::now()));
                    }
                })
                .map_err(|error| DeviceError::Open(error.to_string()))?
        };
        Ok(Box::new(NullStream {
            stop,
            thread: Some(thread),
        }))
    }
}
