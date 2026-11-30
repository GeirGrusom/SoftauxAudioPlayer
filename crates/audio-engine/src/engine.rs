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

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

use softaux_platform::audio_device::{
    AudioHost, DeviceChoice, DeviceError, StreamCallbacks, StreamProblem,
};
use softaux_plugin_host::decoder::SourceInfo;
use softaux_plugin_host::decoders::Decoders;
use softaux_plugin_host::dsp::ParamChange;
use softaux_plugin_host::sandbox::PluginRuntime;

use crate::attribution::{UnderrunCause, UnderrunEvidence, attribute};
use crate::chain::{ChainEvent, ChainUpdate, Retired};
use crate::decode::{
    self, DecodeCommand, DecodeEvent, DecodeSetup, DecoderParams, PipelineFormat, StreamMarker,
    TrackFailure, TrackRequest,
};
use crate::output::{DeviceCallback, OutputControls, OutputEvent, rendered_buffer_frames};
use crate::output_device::{IDLE_CLOSE, OutputDevice};
use crate::render::{self, RenderCommand, RenderEvent, RenderSetup, RenderStatus};

/// How much decoded audio is kept ahead of the render thread.
pub const DECODED_BUFFER: Duration = Duration::from_secs(2);

/// What an engine is started with.
pub struct EngineConfig {
    pub host: Box<dyn AudioHost>,
    pub device: DeviceChoice,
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
    /// The last audio has been heard. Nothing is playing.
    EndOfAudio,
    /// The output ran out of audio.
    Underrun { cause: UnderrunCause },
    /// Audio is flowing again after an underrun.
    Recovered,
    /// Something the DSP chain reports about one of its slots.
    Chain(ChainEvent),
    /// The output device has a problem.
    Device(StreamProblem),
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
    /// The frame of the rendered stream at which the track became audible.
    since_frame: u64,
    /// Where in the track that frame is.
    position: u64,
}

/// What the callbacks of the output stream hand to the engine.
struct StreamEnds {
    rendered: rtrb::Producer<f32>,
    output_events: rtrb::Consumer<OutputEvent>,
}

/// The audio engine. Lives on the control thread.
pub struct Engine {
    // Declared first so that the device is closed before the threads end.
    device: OutputDevice,
    format: PipelineFormat,
    controls: Arc<OutputControls>,
    status: Arc<RenderStatus>,
    decode_commands: Sender<DecodeCommand>,
    decode_events: Receiver<DecodeEvent>,
    render_commands: rtrb::Producer<RenderCommand>,
    retired: rtrb::Consumer<Retired>,
    chain_events: rtrb::Consumer<ChainEvent>,
    render_events: rtrb::Consumer<RenderEvent>,
    output_events: rtrb::Consumer<OutputEvent>,
    problems: Receiver<StreamProblem>,
    threads: Vec<JoinHandle<()>>,
    /// The requests of tracks that may still be heard, by id.
    requests: HashMap<u64, TrackRequest>,
    next: Option<TrackRequest>,
    timeline: VecDeque<(u64, Timed)>,
    audible: Option<Audible>,
    /// The track whose end was the last thing the timeline reached, and where.
    ended: Option<(u64, u64)>,
    /// Tracks whose decoder has been reported as slower than real time.
    slow_decoders: HashMap<u64, String>,
}

impl Engine {
    /// Opens the output device and starts the decode and render threads.
    pub fn start(config: EngineConfig) -> Result<Self, DeviceError> {
        let controls = Arc::new(OutputControls::new(config.volume));
        // Until a track has produced audio, an empty buffer is not a dropout.
        controls.set_expecting_audio(false);

        let ends: Rc<RefCell<Option<StreamEnds>>> = Rc::new(RefCell::new(None));
        let (problem_sender, problems) = mpsc::channel();
        let mut device = OutputDevice::new(config.host, config.device, IDLE_CLOSE);
        let rendered_buffer = config.rendered_buffer;
        let device_format = {
            let controls = Arc::clone(&controls);
            let ends = Rc::clone(&ends);
            device.open(Box::new(move |format| {
                let frames = rendered_buffer_frames(format.sample_rate, rendered_buffer);
                let (rendered, consumer) =
                    rtrb::RingBuffer::new(frames * usize::from(format.channels.max(1)));
                let (producer, output_events) = rtrb::RingBuffer::new(256);
                *ends.borrow_mut() = Some(StreamEnds {
                    rendered,
                    output_events,
                });
                StreamCallbacks {
                    render: Box::new(DeviceCallback::new(
                        consumer,
                        producer,
                        controls,
                        format.sample_rate,
                        format.channels,
                    )),
                    problem: Box::new(move |problem| {
                        let _ = problem_sender.send(problem);
                    }),
                }
            }))?
        };
        let StreamEnds {
            rendered,
            output_events,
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
            block_frames: config.block_frames,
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
        let decode_thread = decode::spawn(DecodeSetup {
            runtime: config.runtime,
            decoders: config.decoders,
            params: config.decoder_params,
            format,
            decoded: decoded_in,
            markers: markers_in,
            commands: decode_commands_out,
            events: decode_events_in,
        });

        Ok(Self {
            device,
            format,
            controls,
            status,
            decode_commands,
            decode_events,
            render_commands,
            retired,
            chain_events,
            render_events,
            output_events,
            problems,
            threads: vec![render_thread, decode_thread],
            requests: HashMap::new(),
            next: None,
            timeline: VecDeque::new(),
            audible: None,
            ended: None,
            slow_decoders: HashMap::new(),
        })
    }

    /// The format of the pipeline, which is the output device's.
    pub fn format(&self) -> PipelineFormat {
        self.format
    }

    fn decode(&self, command: DecodeCommand) {
        // The decode thread ends only when the engine does.
        let _ = self.decode_commands.send(command);
    }

    /// Plays `track` now, in place of whatever is playing.
    pub fn play(&mut self, track: TrackRequest) {
        self.next = None;
        self.requests.insert(track.id, track.clone());
        self.decode(DecodeCommand::Play(track));
    }

    /// Sets the track that follows the current one without a gap, or none.
    pub fn set_next(&mut self, track: Option<TrackRequest>) {
        if let Some(track) = &track {
            self.requests.insert(track.id, track.clone());
        }
        self.next.clone_from(&track);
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

    /// Fades out and holds. Both buffers are kept, so resuming is immediate.
    pub fn pause(&self) {
        self.controls.set_paused(true);
    }

    pub fn resume(&self) {
        self.controls.set_paused(false);
    }

    /// Stops playback and throws away what is buffered.
    pub fn stop(&mut self) {
        self.next = None;
        self.decode(DecodeCommand::Stop);
    }

    pub fn set_volume(&self, volume: f32) {
        self.controls.set_volume(volume);
    }

    pub fn set_muted(&self, muted: bool) {
        self.controls.set_muted(muted);
    }

    /// Sets the gain applied on top of the volume, such as a track's
    /// ReplayGain.
    pub fn set_track_gain(&self, gain: f32) {
        self.controls.set_track_gain(gain);
    }

    /// Gives the render thread a new chain. If the queue to it is full the
    /// update comes back.
    pub fn set_chain(&mut self, update: Box<ChainUpdate>) -> Result<(), Box<ChainUpdate>> {
        self.render_commands
            .push(RenderCommand::SetChain(update))
            .map_err(|rtrb::PushError::Full(command)| match command {
                RenderCommand::SetChain(update) => update,
                _ => unreachable!("the command pushed is the command returned"),
            })
    }

    /// Passes a parameter change to a slot of the chain.
    pub fn set_param(&mut self, slot: u64, change: ParamChange) {
        let _ = self
            .render_commands
            .push(RenderCommand::Param { slot, change });
    }

    /// What the render thread has handed back: slots that left the chain and
    /// updates that have been applied. They are freed here, on the control
    /// thread, when the caller drops them.
    pub fn take_retired(&mut self) -> Vec<Retired> {
        std::iter::from_fn(|| self.retired.pop().ok()).collect()
    }

    /// The track being heard and the position in it, in frames at the
    /// pipeline's rate.
    pub fn position(&self) -> Option<(u64, u64)> {
        let audible = self.audible?;
        let heard = self
            .controls
            .frames_consumed()
            .saturating_sub(audible.since_frame);
        Some((audible.track, audible.position + heard))
    }

    /// The render thread's figures.
    pub fn render_status(&self) -> &RenderStatus {
        &self.status
    }

    /// Frames rendered and not yet taken by the device.
    pub fn buffered_frames(&self) -> u64 {
        self.status
            .frames_rendered()
            .saturating_sub(self.controls.frames_consumed())
    }

    /// Frames of audio the listener has been given.
    pub fn frames_played(&self) -> u64 {
        self.controls.frames_played()
    }

    /// Collects what has happened since the last call, in order.
    pub fn poll(&mut self) -> Vec<EngineEvent> {
        let mut events = Vec::new();

        while let Ok(event) = self.decode_events.try_recv() {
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
                DecodeEvent::DecoderSlow { track, decoder, .. } => {
                    self.slow_decoders.insert(track, decoder);
                }
            }
        }

        while let Ok(event) = self.render_events.pop() {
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

        while let Ok(event) = self.chain_events.pop() {
            events.push(EngineEvent::Chain(event));
        }

        while let Ok(event) = self.output_events.pop() {
            events.push(match event {
                OutputEvent::Underrun { .. } => EngineEvent::Underrun {
                    cause: attribute(&UnderrunEvidence {
                        chain: self.status.chain_load(),
                        waiting_for_decoder: self.status.is_waiting_for_decoder(),
                        slow_decoder: self
                            .audible
                            .and_then(|audible| self.slow_decoders.get(&audible.track))
                            .or_else(|| self.slow_decoders.values().next())
                            .map(String::as_str),
                    }),
                },
                OutputEvent::Recovered { .. } => EngineEvent::Recovered,
            });
        }

        while let Ok(problem) = self.problems.try_recv() {
            events.push(EngineEvent::Device(problem));
        }

        // What the device has reached.
        let consumed = self.controls.frames_consumed();
        while let Some((at_frame, timed)) = self.timeline.front().copied() {
            if at_frame > consumed {
                break;
            }
            self.timeline.pop_front();
            match timed {
                Timed::Marker(StreamMarker::TrackStart {
                    track, position, ..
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
                        since_frame: at_frame,
                        position,
                    });
                    events.push(match followed {
                        Some(from) => EngineEvent::TrackBoundary { from, to: track },
                        None => EngineEvent::TrackStarted { track, position },
                    });
                }
                Timed::Marker(StreamMarker::TrackEnd { track, .. }) => {
                    self.ended = Some((track, at_frame));
                    self.requests.remove(&track);
                    self.slow_decoders.remove(&track);
                }
                Timed::Marker(StreamMarker::EndOfStream { .. } | StreamMarker::Flush { .. }) => {}
                Timed::StreamEnded => {
                    self.audible = None;
                    self.ended = None;
                    events.push(EngineEvent::EndOfAudio);
                }
            }
        }
        events
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // The device goes first, so that nothing is pulling audio while the
        // threads that make it are stopped.
        self.device.close();
        let _ = self.decode_commands.send(DecodeCommand::Shutdown);
        let _ = self.render_commands.push(RenderCommand::Shutdown);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}
