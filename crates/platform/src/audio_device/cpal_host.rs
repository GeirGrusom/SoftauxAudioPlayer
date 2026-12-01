//! The audio device interface on top of `cpal`.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use super::{
    AudioHost, CallbackTiming, DeviceChoice, DeviceError, DeviceInfo, MakeCallback, OutputBuffer,
    OutputFormat, OutputStream, SampleFormat, StreamCallbacks, StreamProblem,
};

pub(super) struct CpalHost {
    host: cpal::Host,
}

impl CpalHost {
    pub(super) fn new() -> Self {
        Self {
            host: preferred_host(),
        }
    }
}

/// PipeWire when this build has it and a server is running; otherwise the
/// platform's default, which on Linux is ALSA.
fn preferred_host() -> cpal::Host {
    #[cfg(all(target_os = "linux", feature = "pipewire"))]
    if let Ok(host) = cpal::host_from_id(cpal::HostId::PipeWire) {
        return host;
    }
    cpal::default_host()
}

struct CpalStream {
    // Held so that the stream keeps running; dropping it closes the device.
    _stream: cpal::Stream,
    format: OutputFormat,
}

impl OutputStream for CpalStream {
    fn format(&self) -> OutputFormat {
        self.format
    }
}

fn problem_of(error: &cpal::Error) -> StreamProblem {
    match error.kind() {
        cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::DeviceNotAvailable => {
            StreamProblem::DeviceChanged(error.to_string())
        }
        cpal::ErrorKind::Xrun => StreamProblem::DeviceDropout,
        _ => StreamProblem::Other(error.to_string()),
    }
}

fn timing_of(info: &cpal::OutputCallbackInfo) -> CallbackTiming {
    let timestamp = info.timestamp();
    CallbackTiming {
        at: std::time::Instant::now(),
        until_heard: Some(timestamp.playback.duration_since(timestamp.callback)),
    }
}

impl AudioHost for CpalHost {
    fn backend(&self) -> String {
        self.host.id().to_string()
    }

    fn output_devices(&self) -> Result<Vec<DeviceInfo>, DeviceError> {
        let default_id = self
            .host
            .default_output_device()
            .and_then(|device| device.id().ok())
            .map(|id| id.to_string());
        let devices = self
            .host
            .output_devices()
            .map_err(|error| DeviceError::Open(error.to_string()))?;
        Ok(devices
            .filter_map(|device| {
                let id = device.id().ok()?.to_string();
                let name = device
                    .description()
                    .map_or_else(|_| id.clone(), |description| description.name().to_owned());
                Some(DeviceInfo {
                    is_default: Some(&id) == default_id.as_ref(),
                    id,
                    name,
                })
            })
            .collect())
    }

    fn open_output(
        &self,
        choice: &DeviceChoice,
        make_callback: MakeCallback,
    ) -> Result<Box<dyn OutputStream>, DeviceError> {
        let device = match choice {
            DeviceChoice::Default => self
                .host
                .default_output_device()
                .ok_or(DeviceError::NoDevice)?,
            DeviceChoice::Id(id) => id
                .parse()
                .ok()
                .and_then(|id| self.host.device_by_id(&id))
                .ok_or_else(|| DeviceError::NotFound(id.clone()))?,
        };
        let supported = device
            .default_output_config()
            .map_err(|error| DeviceError::Open(error.to_string()))?;
        let sample_format = match supported.sample_format() {
            cpal::SampleFormat::F32 => SampleFormat::F32,
            cpal::SampleFormat::I16 => SampleFormat::I16,
            cpal::SampleFormat::I32 => SampleFormat::I32,
            other => return Err(DeviceError::UnsupportedFormat(other.to_string())),
        };
        let config: cpal::StreamConfig = supported.into();
        let format = OutputFormat {
            sample_rate: config.sample_rate,
            channels: config.channels,
            sample_format,
        };

        let StreamCallbacks {
            mut render,
            mut problem,
        } = make_callback(format);
        let on_error = move |error: cpal::Error| problem(problem_of(&error));

        let opened = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                config,
                move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                    render.render(OutputBuffer::F32(data), timing_of(info));
                },
                on_error,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                config,
                move |data: &mut [i16], info: &cpal::OutputCallbackInfo| {
                    render.render(OutputBuffer::I16(data), timing_of(info));
                },
                on_error,
                None,
            ),
            SampleFormat::I32 => device.build_output_stream(
                config,
                move |data: &mut [i32], info: &cpal::OutputCallbackInfo| {
                    render.render(OutputBuffer::I32(data), timing_of(info));
                },
                on_error,
                None,
            ),
        };
        let stream = opened.map_err(|error| DeviceError::Open(error.to_string()))?;
        stream
            .play()
            .map_err(|error| DeviceError::Open(error.to_string()))?;
        Ok(Box::new(CpalStream {
            _stream: stream,
            format,
        }))
    }
}
