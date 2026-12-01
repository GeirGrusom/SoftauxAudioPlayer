//! Audio output devices.
//!
//! The interface the Audio Engine opens an output stream through. A stream is
//! opened in shared mode at whatever rate, channel count and sample format
//! the device is currently running at; the engine adapts to the device, never
//! the other way round.
//!
//! The implementation uses the `cpal` library on every platform. On Linux it
//! talks to PipeWire when a PipeWire server is running and to ALSA otherwise.

mod cpal_host;
mod null_host;

use std::time::{Duration, Instant};

/// The sample type a device takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    F32,
    I16,
    I32,
}

/// What a stream delivers to its device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: SampleFormat,
}

/// The buffer a device hands to the callback to fill: whole frames, with the
/// channels of each frame next to each other.
#[derive(Debug)]
pub enum OutputBuffer<'a> {
    F32(&'a mut [f32]),
    I16(&'a mut [i16]),
    I32(&'a mut [i32]),
}

impl OutputBuffer<'_> {
    /// Samples in the buffer: frames times channels.
    pub fn len(&self) -> usize {
        match self {
            Self::F32(samples) => samples.len(),
            Self::I16(samples) => samples.len(),
            Self::I32(samples) => samples.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// When a callback runs and when the audio it writes will be heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallbackTiming {
    /// When the callback was entered.
    pub at: Instant,
    /// Time from the callback until its first frame reaches the listener,
    /// when the device reports it.
    pub until_heard: Option<Duration>,
}

impl CallbackTiming {
    /// A callback entered now, on a device that does not say when its audio
    /// is heard.
    pub fn now() -> Self {
        Self {
            at: Instant::now(),
            until_heard: None,
        }
    }

    /// When the first frame written in this callback is heard.
    pub fn heard_at(&self) -> Instant {
        self.at + self.until_heard.unwrap_or_default()
    }
}

/// Something wrong with a running stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamProblem {
    /// The device is gone or has changed its format. The stream must be
    /// reopened.
    DeviceChanged(String),
    /// The device reported a dropout of its own.
    DeviceDropout,
    Other(String),
}

/// What the device calls. It runs on the operating system's audio thread: it
/// must not block, lock, allocate or perform I/O.
pub trait OutputCallback: Send + 'static {
    /// Fills `buffer` with the next audio.
    fn render(&mut self, buffer: OutputBuffer<'_>, timing: CallbackTiming);
}

/// What a stream calls while it runs.
pub struct StreamCallbacks {
    /// Called for every buffer the device wants filled.
    pub render: Box<dyn OutputCallback>,
    /// Called when the stream has a problem, on a thread of the audio
    /// backend's choosing. It shares nothing with `render`, so the audio
    /// thread never waits for it.
    pub problem: Box<dyn FnMut(StreamProblem) + Send>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Identifies the device across runs, for saving the listener's choice.
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// Which device to open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DeviceChoice {
    /// Whatever the system's default output is.
    #[default]
    Default,
    /// The device with this id.
    Id(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeviceError {
    #[error("there is no audio output device")]
    NoDevice,
    #[error("the audio device \"{0}\" was not found")]
    NotFound(String),
    #[error("the audio device uses a sample format the player cannot produce: {0}")]
    UnsupportedFormat(String),
    #[error("the audio device could not be opened: {0}")]
    Open(String),
}

/// A running output stream. Dropping it closes the device.
pub trait OutputStream {
    fn format(&self) -> OutputFormat;
}

/// Makes the callbacks for a stream once the device's format is known.
pub type MakeCallback = Box<dyn FnOnce(OutputFormat) -> StreamCallbacks>;

/// The audio system of the platform.
pub trait AudioHost {
    /// The name of the backend in use, such as "PipeWire" or "ALSA".
    fn backend(&self) -> String;

    fn output_devices(&self) -> Result<Vec<DeviceInfo>, DeviceError>;

    /// Opens `choice` in shared mode at its current format and starts it.
    fn open_output(
        &self,
        choice: &DeviceChoice,
        make_callback: MakeCallback,
    ) -> Result<Box<dyn OutputStream>, DeviceError>;
}

/// The audio system of this machine.
pub fn default_host() -> Box<dyn AudioHost> {
    Box::new(cpal_host::CpalHost::new())
}

/// An audio system with one device that takes audio at a device's pace and
/// plays it to nobody: 48 kHz, stereo.
pub fn null_host() -> Box<dyn AudioHost> {
    Box::new(null_host::NullHost { record: None })
}

pub use null_host::{RECORDING_FORMAT, Recording};

/// An audio system as [`null_host`], whose device keeps what it takes in
/// `recording`.
pub fn recording_host(recording: Recording) -> Box<dyn AudioHost> {
    Box::new(null_host::NullHost {
        record: Some(recording),
    })
}
