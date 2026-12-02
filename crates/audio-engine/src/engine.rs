//! The engine as the control thread sees it.
//!
//! [`Engine`] owns the output device, the decode thread and the render
//! thread, and the queues between them. The control thread gives it
//! instructions (play this, seek there, make the chain that) and asks it, by
//! polling, what has happened. Everything it reports is in terms of what the
//! listener hears: a track has started when its first frame reaches the
//! device, not when it was decoded, and a position is the position of the
//! audio being heard, with the DSP chain's latency taken into account.
//!
//! The engine itself runs on the control thread and holds no lock. Its
//! instructions travel on queues, and so do the events it collects.
//!
//! # When the output device changes
//!
//! The pipeline's format is the device's, so the decode thread, the render
//! thread and the buffers between them are built for one device stream and
//! live exactly as long as it does. When the device goes away or changes, the
//! engine takes note of what was playing and where, ends that pipeline, opens
//! the device again and builds a new one. The slots of the DSP chain are
//! handed back. It then waits: the caller gives it a chain prepared for the
//! format it now has and tells it to carry on, and playback resumes from the
//! position it had reached. If no device can be opened the engine says why
//! and stays stopped until it is asked to try again.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use softaux_platform::audio_device::{
    AudioHost, CallbackTiming, DeviceChoice, DeviceError, DeviceInfo, OutputBuffer, OutputCallback,
    OutputFormat, StreamCallbacks, StreamProblem,
};
use softaux_plugin_host::decoder::SourceInfo;
use softaux_plugin_host::decoders::Decoders;
use softaux_plugin_host::dsp::ParamChange;
use softaux_plugin_host::sandbox::{Failure, PluginRuntime};
use softaux_plugin_host::stretcher::StretchError;

use crate::attribution::{UnderrunCause, UnderrunEvidence, attribute};
use crate::chain::{ChainEvent, ChainUpdate, Retired, SwitchOffReason};
use crate::decode::{
    self, DecodeCommand, DecodeEvent, DecodeProgress, DecodeSetup, DecoderParams, PipelineFormat,
    StreamMarker, TrackFailure, TrackRequest,
};
use crate::output::{
    DeviceCallback, MAX_BUFFER, MIN_BUFFER, OutputControls, OutputEvent, rendered_buffer_frames,
};
use crate::output_device::OutputDevice;
use crate::render::{self, RenderCommand, RenderEvent, RenderSetup, RenderStatus};
use crate::stretch::{SharedStretch, StageError, StretchSettings, StretcherSource, Tempo};
use crate::tap::{TapReader, tap};

/// How much decoded audio is kept ahead of the render thread.
pub const DECODED_BUFFER: Duration = Duration::from_secs(2);

/// How much of what was played the analysis tap holds.
pub const TAP_LENGTH: Duration = Duration::from_millis(500);

/// What an engine is started with.
pub struct EngineConfig {
    pub host: Box<dyn AudioHost>,
    pub device: DeviceChoice,
    /// How long after playback stops the device is closed. See
    /// [`crate::output_device::IDLE_CLOSE`].
    pub idle_close: Duration,
    pub runtime: Arc<PluginRuntime>,
    pub decoders: Arc<RwLock<Decoders>>,
    pub decoder_params: DecoderParams,
    /// The listener's volume as a linear factor.
    pub volume: f32,
    /// Length of the rendered-audio buffer.
    pub rendered_buffer: Duration,
    /// The largest block passed to plugins.
    pub block_frames: usize,
}

/// How long after a slot was taken out for being too slow an underrun is
/// still put down to it: the time the buffer it emptied may take to fill.
const REFILL_TIME: Duration = Duration::from_secs(1);

/// What the engine reports.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineEvent {
    /// A track's file was opened, ahead of its being heard.
    TrackOpened {
        track: u64,
        decoder: String,
        info: SourceInfo,
    },
    /// The listener now hears this track, from `position` frames into it.
    /// Reported for the first track, after a skip and after a seek.
    TrackStarted { track: u64, position: u64 },
    /// The listener now hears `to`, which followed `from` without a gap.
    TrackBoundary { from: u64, to: u64 },
    /// A track could not be opened, or stopped before its end.
    TrackFailed {
        track: u64,
        decoder: Option<String>,
        failure: TrackFailure,
    },
    /// The stretcher could not be used and has been taken out of use.
    StretcherFailed { plugin: String, reason: String },
    /// The last audio has been heard. Nothing is playing.
    EndOfAudio,
    /// The output ran out of audio.
    Underrun { cause: UnderrunCause },
    /// Audio is flowing again after an underrun.
    Recovered,
    /// Something the DSP chain reports about one of its slots.
    Chain(ChainEvent),
    /// The output device reported a problem that did not need it reopened.
    Device(StreamProblem),
    /// The output device was opened again, after it changed or was chosen
    /// anew. The chain's slots have been handed back. Playback is on hold
    /// until [`Engine::carry_on`] is called; when `format_changed`, the chain
    /// has to be prepared for the new format first.
    OutputReopened {
        format: PipelineFormat,
        format_changed: bool,
    },
    /// No output device could be opened. Nothing plays until
    /// [`Engine::retry_device`] succeeds.
    DeviceUnavailable { reason: DeviceError },
}

/// An entry on the timeline of things that take effect when the device
/// reaches a frame of the rendered stream.
#[derive(Debug, Clone, Copy)]
enum Timed {
    Marker(StreamMarker),
    StreamEnded,
}

/// The track the listener hears.
#[derive(Debug, Clone, Copy)]
struct Audible {
    track: u64,
    /// The frame of the decoded stream at which the track's audio begins.
    since_decoded: u64,
    /// Where in the track that frame is.
    position: u64,
    /// How fast the track plays from there.
    tempo: Tempo,
}

/// What the callbacks of the output stream hand to the engine.
struct StreamEnds {
    rendered: rtrb::Producer<f32>,
    output_events: rtrb::Consumer<OutputEvent>,
    tap: TapReader,
}

/// The device callback, lent to a stream. A stream that is closed drops its
/// callbacks, and this one goes home then, to be lent to the next stream:
/// the device is closed while nothing plays, and what the callback holds,
/// its end of the rendered-audio buffer above all, belongs to the pipeline.
struct Lent {
    callback: Option<Box<dyn OutputCallback>>,
    home: Sender<Box<dyn OutputCallback>>,
}

impl OutputCallback for Lent {
    fn render(&mut self, buffer: OutputBuffer<'_>, timing: CallbackTiming) {
        if let Some(callback) = &mut self.callback {
            callback.render(buffer, timing);
        }
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        if let Some(callback) = self.callback.take() {
            // Nobody is home once the pipeline has been taken down.
            let _ = self.home.send(callback);
        }
    }
}

/// Plays silence: the callback of a stream that is about to be closed again.
struct Silence;

impl OutputCallback for Silence {
    fn render(&mut self, buffer: OutputBuffer<'_>, _timing: CallbackTiming) {
        match buffer {
            OutputBuffer::F32(samples) => samples.fill(0.0),
            OutputBuffer::I16(samples) => samples.fill(0),
            OutputBuffer::I32(samples) => samples.fill(0),
        }
    }
}

/// How long a closed stream is given to hand its callback back.
const HANDED_BACK: Duration = Duration::from_secs(1);

/// What exists for as long as the device keeps its format: the threads, and
/// the queues to and from them.
struct Pipeline {
    format: PipelineFormat,
    /// The format of the device stream the pipeline was built for.
    device_format: OutputFormat,
    /// Where the device callback comes back to when its stream is closed.
    callback_home: Receiver<Box<dyn OutputCallback>>,
    callback_sender: Sender<Box<dyn OutputCallback>>,
    problem_sender: Sender<StreamProblem>,
    controls: Arc<OutputControls>,
    status: Arc<RenderStatus>,
    decode_progress: Arc<DecodeProgress>,
    stretch_progress: Arc<DecodeProgress>,
    decode_commands: Sender<DecodeCommand>,
    decode_events: Receiver<DecodeEvent>,
    render_commands: rtrb::Producer<RenderCommand>,
    retired: rtrb::Consumer<Retired>,
    chain_events: rtrb::Consumer<ChainEvent>,
    render_events: rtrb::Consumer<RenderEvent>,
    output_events: rtrb::Consumer<OutputEvent>,
    problems: Receiver<StreamProblem>,
    tap: TapReader,
    threads: Vec<JoinHandle<()>>,
}

impl Pipeline {
    /// Ends both threads and returns everything the render thread handed
    /// back, including the slots its chain held at the end.
    fn shut_down(mut self) -> Vec<Retired> {
        let _ = self.decode_commands.send(DecodeCommand::Shutdown);
        let _ = self.render_commands.push(RenderCommand::Shutdown);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
        std::iter::from_fn(|| self.retired.pop().ok()).collect()
    }
}

/// What was playing when the pipeline was taken down, to pick up from.
#[derive(Debug, Clone)]
struct Held {
    /// The track that was being heard, to start at the position reached.
    track: Option<TrackRequest>,
    next: Option<TrackRequest>,
}

/// The audio engine. Lives on the control thread.
pub struct Engine {
    device: OutputDevice,
    /// `None` while no device could be opened.
    pipeline: Option<Pipeline>,
    runtime: Arc<PluginRuntime>,
    decoders: Arc<RwLock<Decoders>>,
    decoder_params: DecoderParams,
    rendered_buffer: Duration,
    block_frames: usize,
    volume: f32,
    muted: bool,
    track_gain: f32,
    paused: bool,
    /// The requests of tracks that may still be heard, by id.
    requests: HashMap<u64, TrackRequest>,
    next: Option<TrackRequest>,
    timeline: VecDeque<(u64, Timed)>,
    audible: Option<Audible>,
    /// The track whose end was the last thing the timeline reached, and where.
    ended: Option<(u64, u64)>,
    /// Tracks whose decoder has been reported as slower than real time.
    slow_decoders: HashMap<u64, String>,
    /// The decoder last found slower than real time, and when its track was
    /// done with, if it has been. The buffer it starved takes a while to
    /// fill again.
    lately_slow_decoder: Option<(String, Option<Instant>)>,
    /// The slot last taken out of the chain for being too slow, with the
    /// share of real time it took and when it was taken out.
    too_slow: Option<(u64, f32, Instant)>,
    /// The stretcher last found to make audio more slowly than it plays, and
    /// when. The buffer it starved takes a while to fill again.
    lately_slow_stretcher: Option<(String, Instant)>,
    /// When the render thread was last seen to be short of decoded audio.
    starved_at: Option<Instant>,
    /// The tempo and pitch the listener has set and the stretcher for them,
    /// as the decode thread reads them.
    stretch: SharedStretch,
    /// Whether something is playing or paused, which keeps the device open.
    playing: bool,
    /// Playback on hold after the device was reopened.
    held: Option<Held>,
    /// Handed back by a pipeline that has been taken down.
    retired_backlog: Vec<Retired>,
    /// Events made outside `poll`, reported by the next one.
    pending_events: Vec<EngineEvent>,
}

impl Engine {
    /// Opens the output device and starts the decode and render threads.
    pub fn start(config: EngineConfig) -> Result<Self, DeviceError> {
        let mut engine = Self {
            device: OutputDevice::new(config.host, config.device, config.idle_close),
            pipeline: None,
            runtime: config.runtime,
            decoders: config.decoders,
            decoder_params: config.decoder_params,
            rendered_buffer: config.rendered_buffer,
            block_frames: config.block_frames,
            volume: config.volume,
            muted: false,
            track_gain: 1.0,
            paused: false,
            requests: HashMap::new(),
            next: None,
            timeline: VecDeque::new(),
            audible: None,
            ended: None,
            slow_decoders: HashMap::new(),
            lately_slow_decoder: None,
            too_slow: None,
            lately_slow_stretcher: None,
            starved_at: None,
            stretch: SharedStretch::default(),
            playing: false,
            held: None,
            retired_backlog: Vec::new(),
            pending_events: Vec::new(),
        };
        engine.pipeline = Some(engine.build_pipeline()?);
        Ok(engine)
    }

    /// Opens the device and builds the threads and queues for its format.
    fn build_pipeline(&mut self) -> Result<Pipeline, DeviceError> {
        let controls = Arc::new(OutputControls::new(self.volume));
        controls.set_muted(self.muted);
        controls.set_track_gain(self.track_gain);
        controls.set_paused(self.paused);
        // Until a track has produced audio, an empty buffer is not a dropout.
        controls.set_expecting_audio(false);

        let ends: Rc<RefCell<Option<StreamEnds>>> = Rc::new(RefCell::new(None));
        let (problem_sender, problems) = mpsc::channel();
        let (callback_sender, callback_home) = mpsc::channel();
        let rendered_buffer = self.rendered_buffer;
        let device_format = {
            let controls = Arc::clone(&controls);
            let ends = Rc::clone(&ends);
            let problem_sender = problem_sender.clone();
            let home = callback_sender.clone();
            self.device.open(Box::new(move |format| {
                let frames = rendered_buffer_frames(format.sample_rate, rendered_buffer);
                let (rendered, consumer) =
                    rtrb::RingBuffer::new(frames * usize::from(format.channels.max(1)));
                let (producer, output_events) = rtrb::RingBuffer::new(256);
                let (tap_writer, tap) = tap(format.sample_rate, format.channels, TAP_LENGTH);
                *ends.borrow_mut() = Some(StreamEnds {
                    rendered,
                    output_events,
                    tap,
                });
                StreamCallbacks {
                    render: Box::new(Lent {
                        callback: Some(Box::new(
                            DeviceCallback::new(
                                consumer,
                                producer,
                                controls,
                                format.sample_rate,
                                format.channels,
                            )
                            .with_tap(tap_writer),
                        )),
                        home,
                    }),
                    problem: Box::new(move |problem| {
                        let _ = problem_sender.send(problem);
                    }),
                }
            }))?
        };
        let StreamEnds {
            rendered,
            output_events,
            tap,
        } = ends
            .borrow_mut()
            .take()
            .ok_or_else(|| DeviceError::Open("the device never asked for its callbacks".into()))?;

        let format = PipelineFormat {
            sample_rate: device_format.sample_rate,
            channels: device_format.channels,
        };
        let channels = usize::from(format.channels.max(1));
        let decoded_frames =
            (u128::from(format.sample_rate) * DECODED_BUFFER.as_micros() / 1_000_000) as usize;
        let (decoded_in, decoded_out) = rtrb::RingBuffer::new(decoded_frames * channels);
        let (markers_in, markers_out) = rtrb::RingBuffer::new(1024);
        let (render_commands, render_commands_out) = rtrb::RingBuffer::new(256);
        let (retired_in, retired) = rtrb::RingBuffer::new(256);
        let (chain_events_in, chain_events) = rtrb::RingBuffer::new(256);
        let (render_events_in, render_events) = rtrb::RingBuffer::new(1024);
        let (decode_commands, decode_commands_out) = mpsc::channel();
        let (decode_events_in, decode_events) = mpsc::channel();
        let status = Arc::new(RenderStatus::default());

        let render_thread = render::spawn(RenderSetup {
            format,
            block_frames: self.block_frames,
            // A plugin that does not return is taken out while a third of the
            // rendered-audio buffer is still to play.
            call_limit: rendered_buffer * 2 / 3,
            decoded: decoded_out,
            markers: markers_out,
            rendered,
            commands: render_commands_out,
            retired: retired_in,
            chain_events: chain_events_in,
            events: render_events_in,
            status: Arc::clone(&status),
            output: Arc::clone(&controls),
        });
        let decode_progress = Arc::new(DecodeProgress::default());
        let stretch_progress = Arc::new(DecodeProgress::default());
        let decode_thread = decode::spawn(DecodeSetup {
            progress: Arc::clone(&decode_progress),
            stretch_progress: Arc::clone(&stretch_progress),
            runtime: Arc::clone(&self.runtime),
            decoders: Arc::clone(&self.decoders),
            params: Arc::clone(&self.decoder_params),
            stretch: Arc::clone(&self.stretch),
            format,
            decoded: decoded_in,
            markers: markers_in,
            commands: decode_commands_out,
            events: decode_events_in,
        });

        Ok(Pipeline {
            format,
            device_format,
            callback_home,
            callback_sender,
            problem_sender,
            controls,
            status,
            decode_progress,
            stretch_progress,
            decode_commands,
            decode_events,
            render_commands,
            retired,
            chain_events,
            render_events,
            output_events,
            problems,
            tap,
            threads: vec![render_thread, decode_thread],
        })
    }

    /// Takes the pipeline down, keeping note of what was playing, and builds
    /// a new one on the device as it now is.
    fn reopen(&mut self) {
        let position = self.position();
        let previous_format = self.pipeline.as_ref().map(|pipeline| pipeline.format);
        if let Some(pipeline) = self.pipeline.take() {
            // Nothing pulls audio while the threads that make it are stopped.
            self.device.close();
            self.retired_backlog.extend(pipeline.shut_down());
        }

        // What was already on hold stays on hold.
        if self.held.is_none() {
            let track = position.and_then(|(track, frames)| {
                let mut request = self.requests.get(&track)?.clone();
                request.start_frame = frames;
                Some(request)
            });
            self.held = Some(Held {
                track,
                next: self.next.clone(),
            });
        }
        self.timeline.clear();
        self.audible = None;
        self.ended = None;

        match self.build_pipeline() {
            Ok(pipeline) => {
                self.pending_events.push(EngineEvent::OutputReopened {
                    format: pipeline.format,
                    format_changed: previous_format != Some(pipeline.format),
                });
                self.pipeline = Some(pipeline);
            }
            Err(reason) => self
                .pending_events
                .push(EngineEvent::DeviceUnavailable { reason }),
        }
    }

    /// Chooses the output device and opens it. Playback is put on hold as
    /// after any change of device.
    pub fn select_device(&mut self, choice: DeviceChoice) {
        self.device.choose(choice);
        self.reopen();
    }

    /// The output devices there are to choose from.
    pub fn output_devices(&self) -> Result<Vec<DeviceInfo>, DeviceError> {
        self.device.devices()
    }

    /// Sets the length of the rendered-audio buffer and opens the device
    /// again with it. Playback is put on hold as after a change of device.
    /// A length the buffer already has changes nothing.
    pub fn set_rendered_buffer(&mut self, length: Duration) {
        let length = length.clamp(MIN_BUFFER, MAX_BUFFER);
        if length != self.rendered_buffer {
            self.rendered_buffer = length;
            self.reopen();
        }
    }

    /// The length of the rendered-audio buffer.
    pub fn rendered_buffer(&self) -> Duration {
        self.rendered_buffer
    }

    /// Tries again to open the output device after it was unavailable.
    pub fn retry_device(&mut self) {
        if self.pipeline.is_none() {
            self.reopen();
        }
    }

    /// Whether an output device is open.
    pub fn has_device(&self) -> bool {
        self.pipeline.is_some()
    }

    /// Resumes what was playing when the device was reopened, from the
    /// position it had reached. Called once the chain for the device's
    /// format has been given.
    pub fn carry_on(&mut self) {
        let Some(held) = self.held.take() else { return };
        if let Some(track) = held.track {
            self.play(track);
            self.set_next(held.next);
        }
    }

    /// Opens the device again after it was closed for having nothing to
    /// play, for the pipeline as it is. Returns whether that was done: it is
    /// not when the device cannot be opened or has another format now.
    fn wake(&mut self) -> bool {
        let Some(pipeline) = &self.pipeline else {
            return false;
        };
        let Ok(callback) = pipeline.callback_home.recv_timeout(HANDED_BACK) else {
            return false;
        };
        let expected = pipeline.device_format;
        let home = pipeline.callback_sender.clone();
        let problem_sender = pipeline.problem_sender.clone();
        let opened = self.device.open(Box::new(move |format| StreamCallbacks {
            // A callback made for one format cannot fill the buffers of
            // another. The stream is closed again by the caller.
            render: if format == expected {
                Box::new(Lent {
                    callback: Some(callback),
                    home,
                })
            } else {
                Box::new(Silence)
            },
            problem: Box::new(move |problem| {
                let _ = problem_sender.send(problem);
            }),
        }));
        let woken = opened == Ok(expected);
        if woken {
            pipeline.controls.set_device_closed(false);
        }
        woken
    }

    /// Whether the device stream is open. It is closed a while after
    /// playback has stopped and opened again when something is played.
    pub fn device_is_open(&self) -> bool {
        self.device.is_open()
    }

    /// The format of the pipeline, which is the output device's.
    /// `None` while no device is open.
    pub fn format(&self) -> Option<PipelineFormat> {
        self.pipeline.as_ref().map(|pipeline| pipeline.format)
    }

    fn decode(&self, command: DecodeCommand) {
        if let Some(pipeline) = &self.pipeline {
            // The decode thread ends only when the pipeline does.
            let _ = pipeline.decode_commands.send(command);
        }
    }

    fn controls(&self) -> Option<&OutputControls> {
        self.pipeline.as_ref().map(|pipeline| &*pipeline.controls)
    }

    /// Plays `track` now, in place of whatever is playing.
    pub fn play(&mut self, track: TrackRequest) {
        self.next = None;
        self.requests.insert(track.id, track.clone());
        self.playing = true;
        self.device.playback_started();
        if self.pipeline.is_some() && !self.device.is_open() && !self.wake() {
            // The device is not what the pipeline was built for. A new one
            // is built, and the track is played once its chain is given.
            self.held = Some(Held {
                track: Some(track),
                next: None,
            });
            self.reopen();
            return;
        }
        self.decode(DecodeCommand::Play(track));
    }

    /// Sets the track that follows the current one without a gap, or none.
    pub fn set_next(&mut self, track: Option<TrackRequest>) {
        if let Some(track) = &track {
            self.requests.insert(track.id, track.clone());
        }
        self.next.clone_from(&track);
        // A track on hold is followed by what is set now.
        if let Some(held) = &mut self.held
            && held.track.is_some()
        {
            held.next.clone_from(&track);
        }
        self.decode(DecodeCommand::SetNext(track));
    }

    /// Moves to `position` frames into the track being heard. Does nothing
    /// when no track is being heard.
    pub fn seek(&mut self, position: u64) {
        let Some(request) = self
            .audible
            .and_then(|audible| self.requests.get(&audible.track))
        else {
            return;
        };
        let mut request = request.clone();
        request.start_frame = position;
        // The track is opened again at the new position. The decode thread is
        // seconds ahead of the listener and may already be in the next track,
        // so repositioning the decoder it has would not do.
        self.decode(DecodeCommand::Play(request));
        self.decode(DecodeCommand::SetNext(self.next.clone()));
    }

    /// Sets the stretcher plugin that changes tempo and pitch, or none.
    /// Without one, audio plays as it is whatever the rate is set to.
    pub fn set_stretcher(&mut self, source: Option<StretcherSource>) {
        let affects_what_plays = {
            let mut settings = self.stretch_settings();
            let stretched = settings.wanted();
            settings.source = source.map(Arc::new);
            settings.failed = false;
            // With the rate unchanged, what plays is the same with any
            // stretcher or none.
            stretched || settings.wanted()
        };
        if affects_what_plays {
            self.start_again_where_it_is();
        }
    }

    /// Sets how fast audio plays and what its frequencies are multiplied
    /// by; 1 is unchanged for both. What is playing carries on from where
    /// the listener is in the file, with a fade out and in as at a seek.
    /// A rate that is already set changes nothing.
    pub fn set_rate(&mut self, tempo: f32, pitch: f32) {
        {
            let mut settings = self.stretch_settings();
            // A rate set again after the stretcher failed is another try.
            if settings.tempo == tempo && settings.pitch == pitch && !settings.failed {
                return;
            }
            let stretched = settings.wanted();
            settings.tempo = tempo;
            settings.pitch = pitch;
            settings.failed = false;
            // Without a stretcher what plays is the same at any rate.
            if !stretched && !settings.wanted() {
                return;
            }
        }
        self.start_again_where_it_is();
    }

    /// The tempo and pitch that are set.
    pub fn rate(&self) -> (f32, f32) {
        let settings = self.stretch_settings();
        (settings.tempo, settings.pitch)
    }

    /// Whether what plays is at the tempo and pitch that are set: they are
    /// unchanged, or there is a stretcher and it has not failed. A stretcher
    /// that failed stays out of use until the rate or the stretcher is set
    /// again.
    pub fn rate_in_effect(&self) -> bool {
        let settings = self.stretch_settings();
        !settings.changed() || settings.wanted()
    }

    fn stretch_settings(&self) -> std::sync::MutexGuard<'_, StretchSettings> {
        self.stretch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Has the track being heard decoded again from where the listener is in
    /// it, which is when the decode thread takes up a new rate or stretcher.
    /// The decoded-audio buffer holds seconds of audio made the old way.
    fn start_again_where_it_is(&mut self) {
        if let Some((_, position)) = self.position() {
            self.seek(position);
        }
    }

    /// Fades out and holds. Both buffers are kept, so resuming is immediate.
    pub fn pause(&mut self) {
        self.paused = true;
        if let Some(controls) = self.controls() {
            controls.set_paused(true);
        }
    }

    pub fn resume(&mut self) {
        self.paused = false;
        if let Some(controls) = self.controls() {
            controls.set_paused(false);
        }
    }

    /// Stops playback and throws away what is buffered.
    pub fn stop(&mut self) {
        self.next = None;
        self.playing = false;
        self.decode(DecodeCommand::Stop);
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume;
        if let Some(controls) = self.controls() {
            controls.set_volume(volume);
        }
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        if let Some(controls) = self.controls() {
            controls.set_muted(muted);
        }
    }

    /// Sets the gain applied on top of the volume, such as a track's
    /// ReplayGain.
    pub fn set_track_gain(&mut self, gain: f32) {
        self.track_gain = gain;
        if let Some(controls) = self.controls() {
            controls.set_track_gain(gain);
        }
    }

    /// Gives the render thread a new chain. If the queue to it is full the
    /// update comes back.
    pub fn set_chain(&mut self, update: Box<ChainUpdate>) -> Result<(), Box<ChainUpdate>> {
        let Some(pipeline) = &mut self.pipeline else {
            return Err(update);
        };
        pipeline
            .render_commands
            .push(RenderCommand::SetChain(update))
            .map_err(|rtrb::PushError::Full(command)| match command {
                RenderCommand::SetChain(update) => update,
                _ => unreachable!("the command pushed is the command returned"),
            })
    }

    /// Passes a parameter change to a slot of the chain.
    pub fn set_param(&mut self, slot: u64, change: ParamChange) {
        if let Some(pipeline) = &mut self.pipeline {
            let _ = pipeline
                .render_commands
                .push(RenderCommand::Param { slot, change });
        }
    }

    /// What the render thread has handed back: slots that left the chain and
    /// updates that have been applied. They are freed here, on the control
    /// thread, when the caller drops them.
    pub fn take_retired(&mut self) -> Vec<Retired> {
        let mut retired = std::mem::take(&mut self.retired_backlog);
        if let Some(pipeline) = &mut self.pipeline {
            retired.extend(std::iter::from_fn(|| pipeline.retired.pop().ok()));
        }
        retired
    }

    /// The track being heard and the position in it, in frames at the
    /// pipeline's rate.
    pub fn position(&self) -> Option<(u64, u64)> {
        let audible = self.audible?;
        // The frame of the decoded stream the device has reached, by what
        // the effects of the chain have read and written: one that plays
        // audio faster reads more of it than it gives out.
        let heard = self
            .render_status()?
            .decoded_at(self.controls()?.frames_consumed())
            .saturating_sub(audible.since_decoded);
        // A frame of the decoded stream is as many frames of the file as
        // the tempo it was stretched at says.
        let of_the_file = (heard as f64 * audible.tempo.factor()).round() as u64;
        Some((audible.track, audible.position + of_the_file))
    }

    /// A reader of the analysis tap: what is being played, for visualizers.
    /// The tap belongs to the open device stream; after the device has been
    /// reopened a new reader has to be taken.
    pub fn tap(&self) -> Option<TapReader> {
        self.pipeline.as_ref().map(|pipeline| pipeline.tap.clone())
    }

    /// The render thread's figures, while a device is open.
    pub fn render_status(&self) -> Option<&RenderStatus> {
        self.pipeline.as_ref().map(|pipeline| &*pipeline.status)
    }

    /// Frames of decoded audio waiting for the render thread when it last
    /// looked.
    pub fn decoded_frames(&self) -> u64 {
        self.pipeline
            .as_ref()
            .map_or(0, |pipeline| pipeline.status.decoded_frames())
    }

    /// Frames rendered and not yet taken by the device.
    pub fn buffered_frames(&self) -> u64 {
        self.pipeline.as_ref().map_or(0, |pipeline| {
            pipeline
                .status
                .frames_rendered()
                .saturating_sub(pipeline.controls.frames_consumed())
        })
    }

    /// Frames of audio the listener has been given since the device was
    /// last opened.
    pub fn frames_played(&self) -> u64 {
        self.controls().map_or(0, OutputControls::frames_played)
    }

    /// Collects what has happened since the last call, in order.
    pub fn poll(&mut self) -> Vec<EngineEvent> {
        let mut events = std::mem::take(&mut self.pending_events);
        let Some(pipeline) = &mut self.pipeline else {
            return events;
        };

        while let Ok(event) = pipeline.decode_events.try_recv() {
            match event {
                DecodeEvent::TrackOpened {
                    track,
                    decoder,
                    info,
                    ..
                } => events.push(EngineEvent::TrackOpened {
                    track,
                    decoder,
                    info,
                }),
                DecodeEvent::TrackFailed {
                    track,
                    decoder,
                    failure,
                } => events.push(EngineEvent::TrackFailed {
                    track,
                    decoder,
                    failure,
                }),
                DecodeEvent::TrackDecoded { .. } => {}
                DecodeEvent::StretcherSlow { plugin, .. } => {
                    self.lately_slow_stretcher = Some((plugin, Instant::now()));
                }
                DecodeEvent::StretcherFailed { plugin, error } => {
                    // A call that ran to its time limit kept the audio
                    // waiting for as long.
                    if matches!(
                        error,
                        StageError::Stretch(StretchError::Failed(Failure::TimeLimit { .. }))
                    ) {
                        self.lately_slow_stretcher = Some((plugin.clone(), Instant::now()));
                    }
                    events.push(EngineEvent::StretcherFailed {
                        plugin,
                        reason: error.to_string(),
                    });
                }
                DecodeEvent::DecoderSlow { track, decoder, .. } => {
                    self.lately_slow_decoder = Some((decoder.clone(), None));
                    self.slow_decoders.insert(track, decoder);
                }
            }
        }

        while let Ok(event) = pipeline.render_events.pop() {
            match event {
                RenderEvent::Marker {
                    marker,
                    at_output_frame,
                } => self
                    .timeline
                    .push_back((at_output_frame, Timed::Marker(marker))),
                RenderEvent::StreamEnded { at_output_frame } => {
                    self.timeline
                        .push_back((at_output_frame, Timed::StreamEnded));
                }
                // What was expected of audio that has been thrown away will
                // not happen.
                RenderEvent::Flushed { .. } => {
                    self.timeline.clear();
                    self.ended = None;
                }
            }
        }

        while let Ok(event) = pipeline.chain_events.pop() {
            match &event {
                ChainEvent::SlotSwitchedOff {
                    id,
                    reason: SwitchOffReason::OverBudget { load },
                } => self.too_slow = Some((*id, *load, Instant::now())),
                // A call that ran past its limit took far longer than the
                // block it was given lasts.
                ChainEvent::SlotFailed {
                    id,
                    failure: Failure::TimeLimit { .. },
                } => self.too_slow = Some((*id, 1.0, Instant::now())),
                _ => {}
            }
            events.push(EngineEvent::Chain(event));
        }
        let lately_too_slow = self
            .too_slow
            .filter(|(_, _, when)| when.elapsed() < REFILL_TIME)
            .map(|(slot, load, _)| (slot, load));

        // The decoder being run may be too slow without having been
        // reported so yet: hung in a call, or only just started.
        let behind = pipeline.decode_progress.slow_decoder();
        // The same goes for the stretcher.
        if let Some(plugin) = pipeline.stretch_progress.behind() {
            self.lately_slow_stretcher = Some((plugin, Instant::now()));
        }
        let slow_stretcher = self
            .lately_slow_stretcher
            .as_ref()
            .filter(|(_, when)| when.elapsed() < REFILL_TIME)
            .map(|(plugin, _)| plugin.as_str());
        let lately_slow = self
            .lately_slow_decoder
            .as_ref()
            .filter(|(_, done)| done.is_none_or(|done| done.elapsed() < REFILL_TIME))
            .map(|(decoder, _)| decoder);
        // An underrun is looked at here a moment after it happened, when
        // the render thread may no longer be waiting for audio. What counts
        // is that it was while the buffer ran dry.
        if pipeline.status.take_waited_for_decoder() || pipeline.status.is_waiting_for_decoder() {
            self.starved_at = Some(Instant::now());
        }
        let starved_lately = self
            .starved_at
            .is_some_and(|when| when.elapsed() < REFILL_TIME);
        while let Ok(event) = pipeline.output_events.pop() {
            events.push(match event {
                OutputEvent::Underrun { .. } => EngineEvent::Underrun {
                    cause: attribute(&UnderrunEvidence {
                        chain: pipeline.status.chain_load(),
                        waiting_for_decoder: pipeline.status.is_waiting_for_decoder(),
                        starved_lately,
                        slow_decoder: self
                            .audible
                            .and_then(|audible| self.slow_decoders.get(&audible.track))
                            .or_else(|| self.slow_decoders.values().next())
                            .or(lately_slow)
                            .or(behind.as_ref())
                            .map(String::as_str),
                        slow_stretcher,
                        lately_too_slow,
                    }),
                },
                OutputEvent::Recovered { .. } => EngineEvent::Recovered,
            });
        }

        // A device that has gone or changed has to be opened again. Other
        // problems are passed on.
        let mut device_changed = false;
        while let Ok(problem) = pipeline.problems.try_recv() {
            match problem {
                StreamProblem::DeviceChanged(_) => device_changed = true,
                other => events.push(EngineEvent::Device(other)),
            }
        }

        // What the device has reached.
        let consumed = pipeline.controls.frames_consumed();
        while let Some((at_frame, timed)) = self.timeline.front().copied() {
            if at_frame > consumed {
                break;
            }
            self.timeline.pop_front();
            match timed {
                Timed::Marker(StreamMarker::TrackStart {
                    at_frame: since_decoded,
                    track,
                    position,
                    tempo,
                }) => {
                    let followed = match (self.ended.take(), self.audible) {
                        (Some((ended, ended_at)), Some(audible))
                            if ended_at == at_frame && audible.track == ended =>
                        {
                            Some(ended)
                        }
                        _ => None,
                    };
                    self.audible = Some(Audible {
                        track,
                        since_decoded,
                        position,
                        tempo,
                    });
                    events.push(match followed {
                        Some(from) => EngineEvent::TrackBoundary { from, to: track },
                        None => EngineEvent::TrackStarted { track, position },
                    });
                }
                Timed::Marker(StreamMarker::TrackEnd { track, .. }) => {
                    self.ended = Some((track, at_frame));
                    self.requests.remove(&track);
                    if let Some(decoder) = self.slow_decoders.remove(&track)
                        && let Some((lately, done)) = &mut self.lately_slow_decoder
                        && *lately == decoder
                    {
                        *done = Some(Instant::now());
                    }
                }
                Timed::Marker(StreamMarker::EndOfStream { .. } | StreamMarker::Flush { .. }) => {}
                Timed::StreamEnded => {
                    self.audible = None;
                    self.ended = None;
                    self.playing = false;
                    events.push(EngineEvent::EndOfAudio);
                }
            }
        }

        // With nothing playing the device is closed after a while, and the
        // render thread, which has nobody to render for, looks up less often.
        let now = Instant::now();
        if !self.playing {
            self.device.playback_stopped(now);
        }
        if self.device.is_open() {
            self.device.tick(now);
            if !self.device.is_open() {
                pipeline.controls.set_device_closed(true);
            }
        }

        if device_changed {
            self.reopen();
            events.append(&mut self.pending_events);
        }
        events
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // The device goes first, so that nothing is pulling audio while the
        // threads that make it are stopped.
        self.device.close();
        if let Some(pipeline) = self.pipeline.take() {
            drop(pipeline.shut_down());
        }
    }
}
