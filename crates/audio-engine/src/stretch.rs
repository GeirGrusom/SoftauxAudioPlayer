//! The stretch stage: a stretcher plugin between the conversion to the
//! pipeline format and the decoded-audio buffer, for as long as the listener
//! has the tempo or the pitch changed.
//!
//! It is the one place where the number of frames changes for the sake of
//! the listener, and it is here, on the decode thread, so that everything
//! from the decoded-audio buffer on stays frame for frame.
//!
//! What goes in is counted in frames of input; what comes out is the
//! stream the rest of the pipeline counts in. The stage keeps the two apart
//! and maps the one onto the other: a track begins and ends at a frame of
//! the input, the stretcher says where in its input each block of its
//! output is from, and from that the stage finds the frame of the stream at
//! which the track's audio begins or ends.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use softaux_plugin_host::decoder::ParamValue;
use softaux_plugin_host::sandbox::{InstanceConfig, PluginRuntime};
use softaux_plugin_host::stretcher::{
    PrepareError, Rate, StretchConfig, StretchError, Stretched, StretcherInstance,
    StretcherTimeLimits,
};
use wasmtime::component::Component;

use crate::decode::{PipelineFormat, StreamMarker};

/// Frames given to a stretcher per call.
pub const STRETCH_FRAMES: usize = 4096;

/// How many times a stretcher is asked for what it holds before it is taken
/// to have given all of it. At a block a call this is hours of audio.
const DRAIN_CALLS: usize = 4096;

/// How fast audio plays, in millionths: a whole number, so that it can sit
/// in a marker and be compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tempo(u32);

impl Tempo {
    /// As the file has it.
    pub const UNCHANGED: Self = Self(1_000_000);

    pub fn of(factor: f32) -> Self {
        Self((f64::from(factor) * 1_000_000.0).round() as u32)
    }

    /// What a length of output is multiplied by to give the length of the
    /// file it plays.
    pub fn factor(self) -> f64 {
        f64::from(self.0) / 1_000_000.0
    }
}

/// The stretcher plugin to use, ready to make instances of.
pub struct StretcherSource {
    /// The id of the plugin.
    pub plugin: String,
    pub component: Component,
    /// Makes the configuration of an instance.
    pub config: Box<dyn Fn() -> InstanceConfig + Send + Sync>,
    /// The value of every parameter of the plugin, in manifest order.
    pub params: Vec<ParamValue>,
    pub times: StretcherTimeLimits,
}

/// What the listener has set, and the stretcher to do it with. Shared
/// between the engine, which sets it, and the decode thread, which reads it
/// whenever it starts on a track afresh.
#[derive(Clone)]
pub struct StretchSettings {
    pub source: Option<Arc<StretcherSource>>,
    /// 1 is unchanged.
    pub tempo: f32,
    /// 1 is unchanged.
    pub pitch: f32,
    /// The stretcher failed and has been taken out of use. It stays out
    /// until the rate or the stretcher is set again.
    pub failed: bool,
}

impl Default for StretchSettings {
    fn default() -> Self {
        Self {
            source: None,
            tempo: 1.0,
            pitch: 1.0,
            failed: false,
        }
    }
}

impl StretchSettings {
    /// Whether the tempo or the pitch is changed.
    pub fn changed(&self) -> bool {
        self.tempo != 1.0 || self.pitch != 1.0
    }

    /// Whether audio is to go through a stretcher: there is one that has
    /// not failed, and the tempo or the pitch is changed.
    pub fn wanted(&self) -> bool {
        self.source.is_some() && !self.failed && self.changed()
    }
}

pub type SharedStretch = Arc<Mutex<StretchSettings>>;

/// Something that happens at a frame of the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// A track's audio begins. `position` is where in the track.
    TrackStart { track: u64, position: u64 },
    /// A track's audio ends.
    TrackEnd { track: u64 },
}

/// Why the stage stopped working.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum StageError {
    #[error(transparent)]
    Prepare(#[from] PrepareError),
    #[error(transparent)]
    Stretch(#[from] StretchError),
}

/// A stretcher at work on the stream.
pub struct Stage {
    source: Arc<StretcherSource>,
    instance: StretcherInstance,
    rate: Rate,
    channels: usize,
    /// Frames of input given since the stretcher was last reset.
    given: u64,
    /// What is still to be placed in the stream, in the order of the input.
    marks: VecDeque<(u64, Mark)>,
    /// A block laid out for the stretcher, channel after channel.
    planar: Vec<f32>,
    /// Time spent inside the stretcher, and how long the audio it has made
    /// in that time lasts, since it was last started afresh.
    spent: Duration,
    made_frames: u64,
    sample_rate: u32,
}

impl Stage {
    /// Makes an instance of the stretcher and prepares it for `format`.
    pub fn new(
        runtime: &PluginRuntime,
        source: Arc<StretcherSource>,
        format: PipelineFormat,
        rate: Rate,
    ) -> Result<Self, StageError> {
        let channels = usize::from(format.channels.max(1));
        let instance = StretcherInstance::prepare(
            runtime,
            &source.component,
            (source.config)(),
            StretchConfig {
                sample_rate: format.sample_rate,
                channels: channels as u32,
                max_block_frames: STRETCH_FRAMES as u32,
            },
            &source.params,
            source.times.clone(),
        )?;
        Ok(Self {
            source,
            instance,
            rate,
            channels,
            given: 0,
            marks: VecDeque::new(),
            planar: Vec::new(),
            spent: Duration::ZERO,
            made_frames: 0,
            sample_rate: format.sample_rate.max(1),
        })
    }

    /// The id of the stretcher plugin.
    pub fn plugin(&self) -> &str {
        &self.source.plugin
    }

    /// Whether this stage is of the stretcher `source`.
    pub fn is_of(&self, source: &Arc<StretcherSource>) -> bool {
        Arc::ptr_eq(&self.source, source)
    }

    /// The rate audio is stretched at from here on.
    pub fn set_rate(&mut self, rate: Rate) {
        self.rate = rate;
    }

    pub fn tempo(&self) -> Tempo {
        Tempo::of(self.rate.tempo)
    }

    /// Time spent inside the stretcher since it was last started afresh.
    pub fn spent(&self) -> Duration {
        self.spent
    }

    /// How long the audio the stretcher has made in that time lasts.
    pub fn made(&self) -> Duration {
        Duration::from_micros(self.made_frames * 1_000_000 / u64::from(self.sample_rate))
    }

    /// Notes that `mark` happens where the input now stands.
    pub fn mark(&mut self, mark: Mark) {
        self.marks.push_back((self.given, mark));
    }

    /// Gives the stretcher `frames`, whole frames with the channels of each
    /// next to each other, and appends what it returns to `out` in the same
    /// layout. `stream_end` is the frame of the stream at which `out` ends
    /// before the call. Marks the output has reached are appended to
    /// `markers` with their place in the stream.
    pub fn push(
        &mut self,
        frames: &[f32],
        out: &mut Vec<f32>,
        stream_end: u64,
        markers: &mut Vec<StreamMarker>,
    ) -> Result<(), StretchError> {
        let mut stream_end = stream_end;
        for block in frames.chunks(STRETCH_FRAMES * self.channels) {
            let count = block.len() / self.channels;
            self.planar.clear();
            for channel in 0..self.channels {
                self.planar
                    .extend(block.iter().skip(channel).step_by(self.channels));
            }
            let began = Instant::now();
            let stretched = self.instance.process(&self.planar, self.rate);
            self.spent += began.elapsed();
            let stretched = stretched?;
            self.given += count as u64;
            stream_end += self.take(&stretched, out, stream_end, markers);
        }
        Ok(())
    }

    /// Has the stretcher give up what it holds, when no more input is
    /// coming, and places every mark that is left. The stretcher starts
    /// afresh afterwards.
    pub fn drain(
        &mut self,
        out: &mut Vec<f32>,
        stream_end: u64,
        markers: &mut Vec<StreamMarker>,
    ) -> Result<(), StretchError> {
        let mut stream_end = stream_end;
        for _ in 0..DRAIN_CALLS {
            let began = Instant::now();
            let stretched = self.instance.drain(self.rate);
            self.spent += began.elapsed();
            let stretched = stretched?;
            if stretched.samples.is_empty() {
                break;
            }
            stream_end += self.take(&stretched, out, stream_end, markers);
        }
        self.restart(stream_end, markers)
    }

    /// Places every mark that is left at `stream_frame` and has the
    /// stretcher forget what it has taken in: what follows is not a
    /// continuation of what went before.
    pub fn restart(
        &mut self,
        stream_frame: u64,
        markers: &mut Vec<StreamMarker>,
    ) -> Result<(), StretchError> {
        let tempo = self.tempo();
        markers.extend(
            self.marks
                .drain(..)
                .map(|(_, mark)| placed(mark, stream_frame, tempo)),
        );
        self.given = 0;
        self.spent = Duration::ZERO;
        self.made_frames = 0;
        self.instance.reset()
    }

    /// Appends a block the stretcher returned to `out`, with the channels of
    /// each frame next to each other, and places the marks it reaches.
    /// Returns the frames appended.
    fn take(
        &mut self,
        stretched: &Stretched,
        out: &mut Vec<f32>,
        stream_end: u64,
        markers: &mut Vec<StreamMarker>,
    ) -> u64 {
        let count = stretched.samples.len() / self.channels;
        out.reserve(stretched.samples.len());
        for frame in 0..count {
            out.extend(
                (0..self.channels).map(|channel| stretched.samples[channel * count + frame]),
            );
        }
        if count == 0 {
            return 0;
        }
        self.made_frames += count as u64;

        // Frame `i` of the block is from `position + i * tempo` of the
        // input. A mark at a frame of the input belongs to the first frame
        // of output that is from there or from after it.
        let tempo = f64::from(self.rate.tempo);
        while let Some(&(at_input, mark)) = self.marks.front() {
            let offset = ((at_input as f64 - stretched.position) / tempo)
                .ceil()
                .max(0.0);
            if offset > count as f64 {
                break;
            }
            self.marks.pop_front();
            markers.push(placed(mark, stream_end + offset as u64, self.tempo()));
        }
        count as u64
    }
}

/// The marker for `mark` at a frame of the stream.
fn placed(mark: Mark, at_frame: u64, tempo: Tempo) -> StreamMarker {
    match mark {
        Mark::TrackStart { track, position } => StreamMarker::TrackStart {
            at_frame,
            track,
            position,
            tempo,
        },
        Mark::TrackEnd { track } => StreamMarker::TrackEnd { at_frame, track },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempo_of_one_is_unchanged() {
        assert_eq!(Tempo::of(1.0), Tempo::UNCHANGED);
    }

    #[test]
    fn factor_of_a_tempo_is_the_number_it_was_made_of() {
        assert_eq!(Tempo::of(0.75).factor(), 0.75);
    }

    #[test]
    fn settings_with_a_changed_tempo_and_no_stretcher_want_no_stretching() {
        let settings = StretchSettings {
            source: None,
            tempo: 2.0,
            ..StretchSettings::default()
        };

        assert!(!settings.wanted());
    }
}
