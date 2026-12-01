//! The decode thread: turns queued tracks into audio in the pipeline format.
//!
//! It opens a track's file, gets a decoder plugin instance for it, pulls
//! decoded audio, converts it to the output's rate and channel count, and
//! keeps the decoded-audio buffer filled. The next track is opened before the
//! current one ends, and its audio follows the current track's last frame
//! directly, so tracks join without a gap.
//!
//! This is the only playback thread that performs I/O or creates plugin
//! instances. A decoder that fails ends its track, with the reason reported,
//! and the next track plays.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use softaux_plugin_host::decoder::{
    DecodeError, DecoderInstance, OpenConfig, ParamValue, SourceHint, SourceInfo,
};
use softaux_plugin_host::decoders::{Decoders, OpenError};
use softaux_plugin_host::io::Source;
use softaux_plugin_host::sandbox::PluginRuntime;
use softaux_plugin_host::stretcher::Rate;

use crate::convert::Converter;
use crate::stretch::{Mark, SharedStretch, Stage, StageError, Tempo};

/// The name of the decode thread.
pub const THREAD_NAME: &str = "decode";

/// Frames asked of a decoder per call.
const DECODE_FRAMES: u32 = 4096;

/// How long the thread sleeps when the decoded-audio buffer is full or there
/// is nothing to decode.
const IDLE_WAIT: Duration = Duration::from_millis(5);

/// Audio a track must have produced before its decoder's speed is judged.
const SPEED_JUDGED_AFTER: Duration = Duration::from_millis(100);

/// A track to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRequest {
    /// Chosen by the caller; comes back in every event and marker about the
    /// track.
    pub id: u64,
    pub path: PathBuf,
    pub subsong: u32,
    /// Where in the track to start, in frames at the pipeline's rate. Not
    /// zero when the listener seeks.
    pub start_frame: u64,
}

/// The format the decode thread converts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PipelineFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeCommand {
    /// Decode this track, now, in place of whatever is being decoded. The
    /// audio decoded so far and not yet heard is marked to be thrown away.
    Play(TrackRequest),
    /// The track to continue with when the current one ends, or none.
    SetNext(Option<TrackRequest>),
    /// Decode nothing. The audio decoded so far and not yet heard is marked
    /// to be thrown away.
    Stop,
    Shutdown,
}

/// Why a track could not be played, or not to its end.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum TrackFailure {
    #[error("the file could not be opened: {0}")]
    File(String),
    #[error("no decoder plugin accepts this file")]
    NoDecoder,
    #[error("the decoder could not open the file: {0}")]
    Open(DecodeError),
    #[error("decoding stopped: {0}")]
    Decode(DecodeError),
}

/// What the decode thread tells the control thread.
#[derive(Debug, Clone, PartialEq)]
pub enum DecodeEvent {
    /// A track's file was opened by a decoder.
    TrackOpened {
        track: u64,
        /// The id of the decoder plugin.
        decoder: String,
        info: SourceInfo,
        /// The name of the thread that opened the file and created the
        /// decoder instance.
        thread: String,
    },
    /// A track could not be opened, or stopped before its end. What it had
    /// produced until then is in the buffer and plays out.
    TrackFailed {
        track: u64,
        decoder: Option<String>,
        failure: TrackFailure,
    },
    /// A track was decoded to its end.
    TrackDecoded { track: u64 },
    /// The stretcher could not be prepared or broke its contract, and is no
    /// longer used. What follows is not stretched.
    StretcherFailed { plugin: String, error: StageError },
    /// The stretcher makes audio more slowly than it plays, and the
    /// decoded-audio buffer has run empty because of it.
    StretcherSlow {
        plugin: String,
        /// Audio made per unit of time spent stretching.
        speed: f32,
    },
    /// A track's decoder produces audio more slowly than it plays, and the
    /// decoded-audio buffer has run empty because of it.
    DecoderSlow {
        track: u64,
        decoder: String,
        /// Audio produced per unit of time spent decoding. Below 1 is slower
        /// than real time.
        speed: f32,
    },
}

/// A position in the stream of frames written to the decoded-audio buffer,
/// counted from the start of the stream, where something begins or ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamMarker {
    /// Everything written before this position is to be thrown away, not
    /// played: the listener has skipped, sought or stopped.
    Flush { at_frame: u64 },
    /// The first frame of a track is at this position. `position` is where in
    /// the track that frame is, in frames at the pipeline's rate: zero unless
    /// the track was started part-way. `tempo` is how fast the track plays
    /// from here: a frame of the stream is that many frames of the track.
    TrackStart {
        at_frame: u64,
        track: u64,
        position: u64,
        tempo: Tempo,
    },
    /// The track's audio ends just before this position.
    TrackEnd { at_frame: u64, track: u64 },
    /// Nothing follows this position until another track is played.
    EndOfStream { at_frame: u64 },
}

/// Gives the current parameter values of a decoder plugin, by plugin id.
pub type DecoderParams = Arc<dyn Fn(&str) -> Vec<ParamValue> + Send + Sync>;

/// What the decode thread works with.
/// How long one call of a decoder may last before the decoder is taken to
/// be what audio is being waited for.
const BEHIND_ALLOWED: Duration = Duration::from_millis(50);

/// How long a decoder must have run for its speed to be judged. A healthy
/// decoder's first call has produced nothing yet for as long as it lasts,
/// and that is not slowness.
const JUDGED_AFTER: Duration = Duration::from_millis(20);

/// How long a decoder found to be behind is still taken to be so. A decoder
/// that hung in one call and then returned with a good deal of audio is
/// ahead again by the figures, while the output it starved is still dry.
const STILL_BEHIND: Duration = Duration::from_secs(1);

/// What the decode thread says about the decoder it is running, as it goes.
/// It is read when the output runs dry, to say whether the decoder is why:
/// also a decoder that has hung in a call, or has not run for long enough
/// to be judged by [`DecodeEvent::DecoderSlow`].
#[derive(Debug)]
pub struct DecodeProgress {
    /// The decoder of the track being decoded; none between tracks.
    decoder: Mutex<Option<String>>,
    /// Time spent in the calls made for that track that have returned, and
    /// how long the audio they produced lasts, in microseconds.
    decode_micros: AtomicU64,
    audio_micros: AtomicU64,
    /// When the call in progress began, in microseconds since `since`, plus
    /// one. Zero when the decoder is not being called.
    call_began: AtomicU64,
    /// When the decoder of this track was last found to be behind, in
    /// microseconds since `since`, plus one. Zero when it has not been.
    found_behind: AtomicU64,
    since: Instant,
}

impl Default for DecodeProgress {
    fn default() -> Self {
        Self {
            decoder: Mutex::new(None),
            decode_micros: AtomicU64::new(0),
            audio_micros: AtomicU64::new(0),
            call_began: AtomicU64::new(0),
            found_behind: AtomicU64::new(0),
            since: Instant::now(),
        }
    }
}

impl DecodeProgress {
    fn micros(time: Duration) -> u64 {
        u64::try_from(time.as_micros()).unwrap_or(u64::MAX)
    }

    fn track_opened(&self, decoder: &str) {
        self.decode_micros.store(0, Relaxed);
        self.audio_micros.store(0, Relaxed);
        self.found_behind.store(0, Relaxed);
        if let Ok(mut current) = self.decoder.lock() {
            *current = Some(decoder.to_owned());
        }
    }

    fn track_closed(&self) {
        if let Ok(mut current) = self.decoder.lock() {
            *current = None;
        }
    }

    fn call_begins(&self) {
        self.call_began
            .store(Self::micros(self.since.elapsed()) + 1, Relaxed);
    }

    /// The call has returned. The times are the track's totals.
    fn call_ended(&self, decode_time: Duration, audio_time: Duration) {
        self.decode_micros.store(Self::micros(decode_time), Relaxed);
        self.audio_micros.store(Self::micros(audio_time), Relaxed);
        self.call_began.store(0, Relaxed);
    }

    /// The decoder being run, when by what is known it is what audio is
    /// being waited for: the call in progress has lasted longer than a call
    /// may, or with that call counted the decoder has taken longer than the
    /// audio it has produced lasts, or either was so the last time this was
    /// asked, not long ago.
    ///
    /// A decoder only a little slower than real time is named as soon as it
    /// has run long enough to be judged. At the start of a track there is
    /// no audio in hand, and the output runs dry long before such a decoder
    /// has fallen far behind.
    pub fn slow_decoder(&self) -> Option<String> {
        self.behind()
    }

    /// The plugin being run, when it is what audio is being waited for. The
    /// same account is kept of the stretcher as of the decoder, and this is
    /// the judgement of either: see [`DecodeProgress::slow_decoder`].
    pub fn behind(&self) -> Option<String> {
        let decoder = self.decoder.lock().ok()?.clone()?;
        let now = Self::micros(self.since.elapsed()) + 1;
        let in_call = match self.call_began.load(Relaxed) {
            0 => 0,
            began => now.saturating_sub(began),
        };
        let spent = self.decode_micros.load(Relaxed) + in_call;
        let produced = self.audio_micros.load(Relaxed);
        let slower = spent >= Self::micros(JUDGED_AFTER) && spent > produced;
        if in_call > Self::micros(BEHIND_ALLOWED) || slower {
            self.found_behind.store(now, Relaxed);
            return Some(decoder);
        }
        let lately = match self.found_behind.load(Relaxed) {
            0 => false,
            found => now.saturating_sub(found) < Self::micros(STILL_BEHIND),
        };
        lately.then_some(decoder)
    }
}

pub struct DecodeSetup {
    /// Where the thread says how the decoder it runs is doing.
    pub progress: Arc<DecodeProgress>,
    /// Where it says how the stretcher is doing, while there is one: the
    /// time spent in it against the audio it has made.
    pub stretch_progress: Arc<DecodeProgress>,
    pub runtime: Arc<PluginRuntime>,
    pub decoders: Arc<RwLock<Decoders>>,
    pub params: DecoderParams,
    /// The tempo and pitch the listener has set, and the stretcher for them.
    pub stretch: SharedStretch,
    pub format: PipelineFormat,
    /// The decoded-audio buffer: whole frames in the pipeline format, the
    /// channels of each frame next to each other.
    pub decoded: rtrb::Producer<f32>,
    pub markers: rtrb::Producer<StreamMarker>,
    pub commands: Receiver<DecodeCommand>,
    pub events: Sender<DecodeEvent>,
}

/// Starts the decode thread. It runs until it is told to shut down or its
/// command channel is closed.
pub fn spawn(setup: DecodeSetup) -> JoinHandle<()> {
    thread::Builder::new()
        .name(THREAD_NAME.into())
        .spawn(move || Worker::new(setup).run())
        .expect("the decode thread starts")
}

/// A track that is open and being decoded.
struct Open {
    track: u64,
    decoder: String,
    instance: DecoderInstance,
    converter: Converter,
    source_rate: u32,
    source_channels: u32,
    /// Where in the track its first decoded frame is, in frames at the
    /// pipeline's rate.
    start_position: u64,
    /// Frames of the track, in the pipeline format, that have been given to
    /// the stretcher.
    converted_frames: u64,
    /// Time spent inside the decoder, and the audio it produced in that time.
    decode_time: Duration,
    audio_time: Duration,
    slow_reported: bool,
}

struct Worker {
    setup: DecodeSetup,
    current: Option<Open>,
    /// The current track has no more audio to decode. It ends once what it
    /// produced has been written to the buffer.
    current_done: bool,
    /// The next track, opened ahead of time.
    next: Option<Open>,
    next_request: Option<TrackRequest>,
    /// The stretcher the audio goes through, while tempo or pitch is
    /// changed.
    stage: Option<Stage>,
    /// Converted audio on its way into the stretcher.
    converted: Vec<f32>,
    /// The stretcher has been reported as slower than real time.
    stretcher_slow_reported: bool,
    /// Audio waiting for room in the decoded-audio buffer.
    pending: Vec<f32>,
    /// How much of `pending` has been written.
    pending_written: usize,
    /// Frames written to the decoded-audio buffer since the thread started.
    frames_written: u64,
    /// An end-of-stream marker has been placed and nothing has played since.
    stream_ended: bool,
    /// The stream ended because it was stopped, not because it ran out.
    stopped: bool,
}

fn extension_of(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
}

impl Worker {
    fn new(setup: DecodeSetup) -> Self {
        Self {
            setup,
            current: None,
            current_done: false,
            next: None,
            next_request: None,
            stage: None,
            converted: Vec::new(),
            stretcher_slow_reported: false,
            pending: Vec::new(),
            pending_written: 0,
            frames_written: 0,
            stream_ended: true,
            stopped: true,
        }
    }

    fn run(mut self) {
        loop {
            // With work to do, commands are only looked for; without, the
            // thread waits for one.
            let busy = self.current.is_some() || !self.pending.is_empty();
            let command = if busy {
                match self.setup.commands.try_recv() {
                    Ok(command) => Some(command),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => return,
                }
            } else {
                match self.setup.commands.recv_timeout(Duration::from_millis(100)) {
                    Ok(command) => Some(command),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            };
            if let Some(command) = command {
                if !self.handle(command) {
                    return;
                }
                continue;
            }
            if busy && !self.step() {
                thread::sleep(IDLE_WAIT);
            }
        }
    }

    fn event(&self, event: DecodeEvent) {
        // Nobody listening is not this thread's concern.
        let _ = self.setup.events.send(event);
    }

    fn marker(&mut self, marker: StreamMarker) {
        // If the reader has stopped reading, markers are lost before this
        // thread is made to wait.
        let _ = self.setup.markers.push(marker);
    }

    /// Opens a track's file with the decoder chosen for it. Reports the
    /// outcome, and returns the open track on success.
    fn open(&self, request: &TrackRequest) -> Option<Open> {
        let failed = |decoder: Option<String>, failure: TrackFailure| {
            self.event(DecodeEvent::TrackFailed {
                track: request.id,
                decoder,
                failure,
            });
        };

        // Checked first so that a missing file is reported as that, and not
        // as a file no decoder accepts.
        if let Err(error) = File::open(&request.path) {
            failed(None, TrackFailure::File(error.to_string()));
            return None;
        }
        let hint = SourceHint {
            extension: extension_of(&request.path),
            media_type: None,
        };
        let config = OpenConfig {
            output_sample_rate: self.setup.format.sample_rate,
            output_channels: u32::from(self.setup.format.channels),
            subsong: request.subsong,
            metadata_only: false,
        };
        let open_source =
            || -> std::io::Result<Box<dyn Source>> { Ok(Box::new(File::open(&request.path)?)) };
        let opened = {
            let decoders = self
                .setup
                .decoders
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            decoders.open(
                &self.setup.runtime,
                &open_source,
                &hint,
                config,
                self.setup.params.as_ref(),
            )
        };
        match opened {
            Ok(mut source) => {
                // Starting part-way: the decoder is asked to seek, and says
                // where it actually landed. A source that cannot seek starts
                // at its beginning.
                let rate = u64::from(self.setup.format.sample_rate);
                let source_rate = u64::from(source.info.sample_rate);
                let start_position = if request.start_frame == 0 {
                    0
                } else {
                    source
                        .instance
                        .seek(request.start_frame * source_rate / rate)
                        .map_or(0, |reached| reached * rate / source_rate)
                };
                self.event(DecodeEvent::TrackOpened {
                    track: request.id,
                    decoder: source.decoder.clone(),
                    info: source.info.clone(),
                    thread: thread::current().name().unwrap_or_default().to_owned(),
                });
                Some(Open {
                    track: request.id,
                    converter: Converter::new(
                        source.info.sample_rate,
                        source.info.channels,
                        self.setup.format.sample_rate,
                        self.setup.format.channels,
                    ),
                    source_rate: source.info.sample_rate,
                    source_channels: source.info.channels,
                    start_position,
                    decoder: source.decoder,
                    instance: source.instance,
                    converted_frames: 0,
                    decode_time: Duration::ZERO,
                    audio_time: Duration::ZERO,
                    slow_reported: false,
                })
            }
            Err(OpenError::NoDecoder) => {
                failed(None, TrackFailure::NoDecoder);
                None
            }
            Err(OpenError::Source(error)) => {
                failed(None, TrackFailure::File(error));
                None
            }
            Err(OpenError::Decoder { decoder, error }) => {
                failed(Some(decoder), TrackFailure::Open(error));
                None
            }
        }
    }

    /// Makes `track` the current one and marks where its audio starts. With
    /// no track, marks the end of the stream.
    fn start(&mut self, track: Option<Open>) {
        self.current_done = false;
        match &track {
            Some(open) => {
                self.stream_ended = false;
                // The track that follows may have been opened long before:
                // it is from here on that its decoder is the one being run.
                self.setup.progress.track_opened(&open.decoder);
                let (track, position) = (open.track, open.start_position);
                self.mark(Mark::TrackStart { track, position });
            }
            None if !self.stream_ended => {
                self.stream_ended = true;
                // Nothing follows: what the stretcher still holds is the end
                // of the audio.
                self.drain_stage();
                self.marker(StreamMarker::EndOfStream {
                    at_frame: self.stream_end(),
                });
            }
            None => {}
        }
        self.current = track;
    }

    /// Ends the current track where the stream now stands.
    fn end_current(&mut self) {
        if let Some(ended) = self.current.take() {
            self.setup.progress.track_closed();
            self.mark(Mark::TrackEnd { track: ended.track });
        }
    }

    /// The frame of the stream at which the audio in hand ends: what has
    /// been written and what waits to be.
    fn stream_end(&self) -> u64 {
        let channels = usize::from(self.setup.format.channels.max(1));
        self.frames_written + ((self.pending.len() - self.pending_written) / channels) as u64
    }

    /// Notes something that happens where the audio now stands. Without a
    /// stretcher that is a frame of the stream. With one it is a frame of
    /// the stretcher's input, and the stage places it in the stream when
    /// the stretcher's output has reached it.
    fn mark(&mut self, mark: Mark) {
        match &mut self.stage {
            Some(stage) => stage.mark(mark),
            None => {
                let at_frame = self.frames_written;
                self.marker(match mark {
                    Mark::TrackStart { track, position } => StreamMarker::TrackStart {
                        at_frame,
                        track,
                        position,
                        tempo: Tempo::UNCHANGED,
                    },
                    Mark::TrackEnd { track } => StreamMarker::TrackEnd { at_frame, track },
                });
            }
        }
    }

    /// Takes the stretcher out of use after it failed, and says so. The
    /// marks it had not placed are placed where the audio in hand ends, and
    /// the track being decoded is marked as going on from there at the
    /// file's own tempo: what follows is not stretched, and the listener's
    /// place in the file is counted accordingly. The stretcher stays out of
    /// use until the listener sets the rate or the stretcher again.
    fn stage_failed(&mut self, error: StageError) {
        let Some(mut stage) = self.stage.take() else {
            return;
        };
        self.setup.stretch_progress.track_closed();
        self.setup
            .stretch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .failed = true;
        let mut markers = Vec::new();
        // The stretcher is not used again, so whether it can still be reset
        // makes no difference.
        let _ = stage.restart(self.stream_end(), &mut markers);
        for marker in markers {
            self.marker(marker);
        }
        if let Some(open) = &self.current {
            let marker = StreamMarker::TrackStart {
                at_frame: self.stream_end(),
                track: open.track,
                position: open.start_position + open.converted_frames,
                tempo: Tempo::UNCHANGED,
            };
            self.marker(marker);
        }
        self.event(DecodeEvent::StretcherFailed {
            plugin: stage.plugin().to_owned(),
            error,
        });
    }

    /// Tells what the stretcher has spent and made, and reports it as slow
    /// when it makes audio more slowly than it plays and the reader has
    /// emptied the decoded-audio buffer.
    fn judge_stretcher(&mut self) {
        let Some(stage) = &self.stage else {
            return;
        };
        let (spent, made) = (stage.spent(), stage.made());
        self.setup.stretch_progress.call_ended(spent, made);
        let buffer_empty = self.setup.decoded.slots() == self.setup.decoded.buffer().capacity();
        if made >= SPEED_JUDGED_AFTER
            && spent > made
            && buffer_empty
            && !self.stretcher_slow_reported
        {
            self.stretcher_slow_reported = true;
            self.event(DecodeEvent::StretcherSlow {
                plugin: stage.plugin().to_owned(),
                speed: made.as_secs_f32() / spent.as_secs_f32(),
            });
        }
    }

    /// Has the stretcher give up the audio it holds, at the end of the
    /// stream.
    fn drain_stage(&mut self) {
        let Some(stage) = &mut self.stage else {
            return;
        };
        let stream_end = self.frames_written
            + ((self.pending.len() - self.pending_written)
                / usize::from(self.setup.format.channels.max(1))) as u64;
        let mut markers = Vec::new();
        self.setup.stretch_progress.call_begins();
        let drained = stage.drain(&mut self.pending, stream_end, &mut markers);
        for marker in markers {
            self.marker(marker);
        }
        match drained {
            // Drained, the stretcher starts afresh, and so does its account.
            Ok(()) => self
                .setup
                .stretch_progress
                .call_ended(Duration::ZERO, Duration::ZERO),
            Err(error) => self.stage_failed(error.into()),
        }
    }

    /// Sets the stage up for a track that is started afresh: with the
    /// stretcher and the rate the listener has now, or without one.
    fn arm_stage(&mut self) {
        let settings = self
            .setup
            .stretch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        self.stretcher_slow_reported = false;
        let Some(source) = settings.source.clone().filter(|_| settings.wanted()) else {
            self.stage = None;
            self.setup.stretch_progress.track_closed();
            return;
        };
        self.setup.stretch_progress.track_opened(&source.plugin);
        let rate = Rate {
            tempo: settings.tempo,
            pitch: settings.pitch,
        };
        match &mut self.stage {
            Some(stage) if stage.is_of(&source) => stage.set_rate(rate),
            _ => {
                self.stage = None;
                let plugin = source.plugin.clone();
                match Stage::new(&self.setup.runtime, source, self.setup.format, rate) {
                    Ok(stage) => self.stage = Some(stage),
                    Err(error) => {
                        self.setup.stretch_progress.track_closed();
                        self.setup
                            .stretch
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .failed = true;
                        self.event(DecodeEvent::StretcherFailed { plugin, error });
                    }
                }
            }
        }
    }

    /// Handles one command. Returns false when the thread should end.
    fn handle(&mut self, command: DecodeCommand) -> bool {
        match command {
            DecodeCommand::Play(request) => {
                self.flush();
                self.arm_stage();
                self.stopped = false;
                self.stream_ended = false;
                let opened = self.open(&request);
                self.start(opened);
            }
            DecodeCommand::Stop => {
                self.flush();
                self.stopped = true;
                self.stream_ended = false;
                self.start(None);
            }
            DecodeCommand::SetNext(request) => {
                // A track already opened ahead is kept only if it is still
                // the one wanted.
                let kept = matches!(
                    (&self.next, &request),
                    (Some(open), Some(request)) if open.track == request.id
                );
                if !kept {
                    self.next = None;
                    self.next_request = request;
                }
                // The current track may have been decoded to its end before
                // it was known what follows it: a short track, or an answer
                // that took a while. What follows is then appended where the
                // stream ended. The listener is still seconds behind.
                if self.current.is_none()
                    && !self.stopped
                    && let Some(request) = self.next_request.take()
                    && let Some(opened) = self.open(&request)
                {
                    self.start(Some(opened));
                }
            }
            DecodeCommand::Shutdown => return false,
        }
        true
    }

    /// Drops everything in hand and marks what has been written as not to be
    /// played.
    fn flush(&mut self) {
        // Audio that has not reached the buffer yet is simply dropped.
        self.pending.clear();
        self.pending_written = 0;
        self.end_current();
        self.next = None;
        self.next_request = None;
        // What the stretcher holds is from before the flush and goes with
        // it. Marks it had not placed belong where the stream now ends.
        if let Some(stage) = &mut self.stage {
            let mut markers = Vec::new();
            let restarted = stage.restart(self.frames_written, &mut markers);
            for marker in markers {
                self.marker(marker);
            }
            if let Err(error) = restarted {
                self.stage_failed(error.into());
            }
        }
        self.marker(StreamMarker::Flush {
            at_frame: self.frames_written,
        });
    }

    /// Does one piece of work. Returns false when there was nothing to do but
    /// wait for room in the decoded-audio buffer.
    fn step(&mut self) -> bool {
        self.open_next_ahead();

        if !self.pending.is_empty() && !self.write_pending() {
            return false;
        }
        if self.current_done {
            self.end_current();
            let following = self.next.take().or_else(|| {
                let request = self.next_request.take()?;
                self.open(&request)
            });
            self.start(following);
            return true;
        }
        self.decode_block();
        true
    }

    /// Opens the next track while the current one is still playing, so that
    /// it is ready when the current one ends.
    fn open_next_ahead(&mut self) {
        if self.current.is_some()
            && self.next.is_none()
            && let Some(request) = self.next_request.take()
        {
            self.next = self.open(&request);
        }
    }

    /// Writes as much pending audio as the decoded-audio buffer has room for.
    /// Returns whether all of it has been written.
    fn write_pending(&mut self) -> bool {
        let channels = usize::from(self.setup.format.channels.max(1));
        let waiting = &self.pending[self.pending_written..];
        let room = self.setup.decoded.slots() / channels * channels;
        let count = waiting.len().min(room);
        if count > 0 {
            let chunk = self
                .setup
                .decoded
                .write_chunk_uninit(count)
                .expect("no more than the slots just counted are written");
            chunk.fill_from_iter(waiting[..count].iter().copied());
            self.pending_written += count;
            self.frames_written += (count / channels) as u64;
        }
        if self.pending_written == self.pending.len() {
            self.pending.clear();
            self.pending_written = 0;
            true
        } else {
            false
        }
    }

    /// Decodes one block of the current track into `pending`.
    fn decode_block(&mut self) {
        let Some(open) = &mut self.current else {
            return;
        };
        let start = Instant::now();
        self.setup.progress.call_begins();
        let result = open.instance.decode(DECODE_FRAMES);
        open.decode_time += start.elapsed();
        if let Ok(block) = &result {
            let frames = block.len() as u64 / u64::from(open.source_channels.max(1));
            let audio =
                Duration::from_micros(frames * 1_000_000 / u64::from(open.source_rate.max(1)));
            self.setup
                .progress
                .call_ended(open.decode_time, open.audio_time + audio);
        } else {
            self.setup
                .progress
                .call_ended(open.decode_time, open.audio_time);
        }

        let event = match result {
            Ok(block) if block.is_empty() => Some(DecodeEvent::TrackDecoded { track: open.track }),
            Ok(block) => {
                let frames = block.len() as u64 / u64::from(open.source_channels.max(1));
                open.audio_time +=
                    Duration::from_micros(frames * 1_000_000 / u64::from(open.source_rate.max(1)));
                if self.stage.is_some() {
                    self.converted.clear();
                    open.converter.push(&block, &mut self.converted);
                } else {
                    open.converter.push(&block, &mut self.pending);
                }
                None
            }
            Err(error) => Some(DecodeEvent::TrackFailed {
                track: open.track,
                decoder: Some(open.decoder.clone()),
                failure: TrackFailure::Decode(error),
            }),
        };
        match event {
            Some(event) => {
                // The end of the track, by its own account or by failure.
                // What it produced until now is kept and plays out.
                if self.stage.is_some() {
                    self.converted.clear();
                    open.converter.finish(&mut self.converted);
                } else {
                    open.converter.finish(&mut self.pending);
                }
                self.current_done = true;
                // The decoder has no more to do.
                self.setup.progress.track_closed();
                self.event(event);
                self.stretch_converted();
            }
            None => {
                self.stretch_converted();
                self.judge_speed();
            }
        }
    }

    /// Passes the audio just converted through the stretcher, when there is
    /// one, on its way to the decoded-audio buffer.
    fn stretch_converted(&mut self) {
        let Some(stage) = &mut self.stage else {
            return;
        };
        let channels = usize::from(self.setup.format.channels.max(1));
        let stream_end =
            self.frames_written + ((self.pending.len() - self.pending_written) / channels) as u64;
        let mut markers = Vec::new();
        self.setup.stretch_progress.call_begins();
        let pushed = stage.push(&self.converted, &mut self.pending, stream_end, &mut markers);
        for marker in markers {
            self.marker(marker);
        }
        let frames = (self.converted.len() / channels) as u64;
        match pushed {
            Ok(()) => self.judge_stretcher(),
            Err(error) => {
                // The audio the stretcher failed on is the first that plays
                // as it is.
                self.stage_failed(error.into());
                self.pending.extend_from_slice(&self.converted);
            }
        }
        if let Some(open) = &mut self.current {
            open.converted_frames += frames;
        }
        self.converted.clear();
    }

    /// Reports the current decoder as slow when it produces audio more slowly
    /// than it plays and the reader has emptied the decoded-audio buffer.
    fn judge_speed(&mut self) {
        let buffer_empty = self.setup.decoded.slots() == self.setup.decoded.buffer().capacity();
        let Some(open) = &mut self.current else {
            return;
        };
        let slow = open.audio_time >= SPEED_JUDGED_AFTER && open.decode_time > open.audio_time;
        if slow && buffer_empty && !open.slow_reported {
            open.slow_reported = true;
            let event = DecodeEvent::DecoderSlow {
                track: open.track,
                decoder: open.decoder.clone(),
                speed: open.audio_time.as_secs_f32() / open.decode_time.as_secs_f32(),
            };
            self.event(event);
        }
    }
}

#[cfg(test)]
mod progress_tests {
    use super::*;

    // nornheim: SOFT-13/AC17
    #[test]
    fn decoder_that_took_longer_than_the_audio_it_produced_lasts_is_named_as_slow() {
        let progress = DecodeProgress::default();
        progress.track_opened("org.example.flac");

        progress.call_ended(Duration::from_millis(900), Duration::from_millis(400));

        assert_eq!(progress.slow_decoder().as_deref(), Some("org.example.flac"));
    }

    // nornheim: SOFT-13/AC17
    #[test]
    fn decoder_that_has_been_in_one_call_for_longer_than_allowed_is_named_as_slow() {
        let progress = DecodeProgress::default();
        progress.track_opened("org.example.flac");
        // It was quick until now: a second of audio in a millisecond.
        progress.call_ended(Duration::from_millis(1), Duration::from_secs(1));
        progress.call_begins();

        thread::sleep(BEHIND_ALLOWED + Duration::from_millis(20));

        assert_eq!(progress.slow_decoder().as_deref(), Some("org.example.flac"));
    }

    // nornheim: SOFT-13/AC17
    #[test]
    fn decoder_a_little_slower_than_real_time_is_named_after_its_first_call() {
        let progress = DecodeProgress::default();
        progress.track_opened("org.example.flac");

        // 26 ms for 21 ms of audio.
        progress.call_ended(Duration::from_millis(26), Duration::from_millis(21));

        assert_eq!(progress.slow_decoder().as_deref(), Some("org.example.flac"));
    }

    // nornheim: SOFT-13/AC17
    #[test]
    fn decoder_early_in_its_first_call_is_named_by_nobody() {
        let progress = DecodeProgress::default();
        progress.track_opened("org.example.flac");

        progress.call_begins();

        assert_eq!(progress.slow_decoder(), None);
    }

    // nornheim: SOFT-13/AC17
    #[test]
    fn decoder_that_keeps_ahead_of_the_audio_it_produces_is_named_by_nobody() {
        let progress = DecodeProgress::default();
        progress.track_opened("org.example.flac");

        progress.call_ended(Duration::from_millis(40), Duration::from_millis(4000));

        assert_eq!(progress.slow_decoder(), None);
    }

    // nornheim: SOFT-13/AC17
    #[test]
    fn decoder_found_behind_during_a_call_is_still_named_when_the_call_has_returned_with_its_audio()
    {
        let progress = DecodeProgress::default();
        progress.track_opened("org.example.flac");
        progress.call_begins();
        thread::sleep(BEHIND_ALLOWED + Duration::from_millis(20));
        progress.slow_decoder();

        // The call returned with more audio than the time it took.
        progress.call_ended(Duration::from_millis(70), Duration::from_millis(500));

        assert_eq!(progress.slow_decoder().as_deref(), Some("org.example.flac"));
    }

    // nornheim: SOFT-13/AC17
    #[test]
    fn decoder_found_behind_in_one_track_is_named_by_nobody_once_the_next_track_is_opened() {
        let progress = DecodeProgress::default();
        progress.track_opened("org.example.flac");
        progress.call_ended(Duration::from_millis(900), Duration::from_millis(400));
        progress.slow_decoder();

        progress.track_opened("org.example.opus");

        assert_eq!(progress.slow_decoder(), None);
    }

    // nornheim: SOFT-13
    #[test]
    fn decoder_of_a_track_that_has_been_closed_is_named_by_nobody() {
        let progress = DecodeProgress::default();
        progress.track_opened("org.example.flac");
        progress.call_ended(Duration::from_millis(900), Duration::from_millis(400));

        progress.track_closed();

        assert_eq!(progress.slow_decoder(), None);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use softaux_plugin_host::catalog::{Origin, load_package};
    use softaux_plugin_host::decoder::PluginError;
    use softaux_plugin_host::decoders::CompiledDecoder;
    use softaux_plugin_host::engine;
    use softaux_plugin_host::host_state::Assets;
    use softaux_plugin_host::manifest::PluginKind;
    use softaux_plugin_host::package::{PACKAGE_EXTENSION, PackageLimits};
    use softaux_plugin_host::sandbox::{Failure, InstanceConfig};
    use softaux_plugin_host::stretcher::StretcherTimeLimits;
    use softaux_plugin_host::stretcher::{Malformed, StretchError};
    use softaux_test_fixtures::Fixture;
    use softaux_test_fixtures::model::{
        faulty_decoder, faulty_stretcher, stretcher, sxpcm, sxtone,
    };
    use tempfile::TempDir;
    use wasmtime::component::Component;

    use super::*;
    use crate::stretch::{StretchSettings, StretcherSource};

    const STEREO_48K: PipelineFormat = PipelineFormat {
        sample_rate: 48_000,
        channels: 2,
    };
    const WAIT: Duration = Duration::from_secs(20);

    /// A decode thread over the fixture decoders, with the far ends of its
    /// buffer and queues.
    struct Rig {
        directory: TempDir,
        commands: mpsc::Sender<DecodeCommand>,
        events: mpsc::Receiver<DecodeEvent>,
        decoded: rtrb::Consumer<f32>,
        markers: rtrb::Consumer<StreamMarker>,
        thread: Option<JoinHandle<()>>,
        next_id: u64,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = self.commands.send(DecodeCommand::Shutdown);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    struct RigOptions {
        format: PipelineFormat,
        buffer_frames: usize,
        decode_limit: Duration,
        faulty_params: Vec<ParamValue>,
        /// The stretcher to use and the rate that is set, if any.
        stretch: Option<Stretching>,
    }

    /// A fixture stretcher and the rate the listener has set.
    struct Stretching {
        fixture: Fixture,
        params: Vec<ParamValue>,
        tempo: f32,
        pitch: f32,
        times: StretcherTimeLimits,
    }

    /// The faulty stretcher fixture at double tempo, which does what `mode`
    /// says once it has taken `good_frames` frames.
    fn faulty_stretching(mode: faulty_stretcher::Mode, good_frames: i32) -> Option<Stretching> {
        Some(Stretching {
            fixture: Fixture::FaultyStretcher,
            params: vec![
                ParamValue::Choice(mode.choice()),
                ParamValue::Integer(0),
                ParamValue::Integer(good_frames),
            ],
            tempo: 2.0,
            pitch: 1.0,
            times: StretcherTimeLimits::default(),
        })
    }

    /// The failure of the stretcher among `events`.
    fn stretcher_failure(events: &[DecodeEvent]) -> Option<(&str, &StageError)> {
        events.iter().find_map(|event| match event {
            DecodeEvent::StretcherFailed { plugin, error } => Some((plugin.as_str(), error)),
            _ => None,
        })
    }

    /// The stretcher fixture holding back `hold` frames, at `tempo`.
    fn stretching(tempo: f32, hold: i32) -> Option<Stretching> {
        Some(Stretching {
            fixture: Fixture::Stretcher,
            params: vec![ParamValue::Integer(hold)],
            tempo,
            pitch: 1.0,
            times: StretcherTimeLimits::default(),
        })
    }

    /// What the stretcher fixture makes of `samples`, stereo with the
    /// channels of each frame next to each other, at `tempo`.
    fn stretched(samples: &[f32], tempo: f64) -> Vec<f32> {
        let frames = samples.len() / 2;
        let planar: Vec<f32> = (0..2)
            .flat_map(|channel| samples.iter().skip(channel).step_by(2).copied())
            .collect();
        let made = stretcher::Stretcher::new(2).process(&planar, tempo).samples;
        let count = made.len() / 2;
        debug_assert!(frames >= count || tempo < 1.0);
        (0..count)
            .flat_map(|frame| [made[frame], made[count + frame]])
            .collect()
    }

    impl Default for RigOptions {
        fn default() -> Self {
            Self {
                format: STEREO_48K,
                buffer_frames: 1 << 19,
                decode_limit: Duration::from_secs(20),
                faulty_params: Vec::new(),
                stretch: None,
            }
        }
    }

    fn rig(options: RigOptions) -> Rig {
        let directory = TempDir::new().unwrap();
        let runtime = Arc::new(PluginRuntime::new(engine::new().unwrap()).unwrap());
        let compiled = [
            Fixture::PcmDecoder,
            Fixture::ToneDecoder,
            Fixture::FaultyDecoder,
        ]
        .into_iter()
        .map(|fixture| {
            let package = directory
                .path()
                .join(format!("{}.{PACKAGE_EXTENSION}", fixture.id()));
            std::fs::write(&package, fixture.package()).unwrap();
            let (plugin, component) = load_package(&package, &PackageLimits::default()).unwrap();
            CompiledDecoder {
                plugin,
                origin: Origin::Bundled,
                package,
                component: Component::new(runtime.engine(), component).unwrap(),
            }
        })
        .collect();
        let mut decoders = Decoders::new(compiled);
        decoders.times.decode = options.decode_limit;

        let channels = usize::from(options.format.channels);
        let (decoded_in, decoded) = rtrb::RingBuffer::new(options.buffer_frames * channels);
        let (markers_in, markers) = rtrb::RingBuffer::new(256);
        let (commands, commands_out) = mpsc::channel();
        let (events_in, events) = mpsc::channel();
        let faulty_params = options.faulty_params;
        let stretch = match options.stretch {
            Some(stretching) => StretchSettings {
                source: Some(Arc::new(StretcherSource {
                    plugin: stretching.fixture.id().to_owned(),
                    component: Component::new(runtime.engine(), stretching.fixture.component())
                        .unwrap(),
                    config: Box::new(move || InstanceConfig {
                        kind: PluginKind::Stretcher,
                        plugin: Some(stretching.fixture.id().to_owned()),
                        memory_ceiling: 64 * 1024 * 1024,
                        assets: Assets::none(),
                    }),
                    params: stretching.params,
                    times: stretching.times,
                })),
                tempo: stretching.tempo,
                pitch: stretching.pitch,
                failed: false,
            },
            None => StretchSettings::default(),
        };
        let thread = spawn(DecodeSetup {
            progress: Arc::default(),
            stretch_progress: Arc::default(),
            runtime,
            decoders: Arc::new(RwLock::new(decoders)),
            params: Arc::new(move |id| {
                if id == Fixture::FaultyDecoder.id() {
                    faulty_params.clone()
                } else {
                    Vec::new()
                }
            }),
            stretch: Arc::new(Mutex::new(stretch)),
            format: options.format,
            decoded: decoded_in,
            markers: markers_in,
            commands: commands_out,
            events: events_in,
        });
        Rig {
            directory,
            commands,
            events,
            decoded,
            markers,
            thread: Some(thread),
            next_id: 1,
        }
    }

    impl Rig {
        /// Writes a file into the rig's directory and returns a request for it.
        fn track(&mut self, name: &str, contents: &[u8]) -> TrackRequest {
            let path = self.directory.path().join(name);
            std::fs::write(&path, contents).unwrap();
            let id = self.next_id;
            self.next_id += 1;
            TrackRequest {
                id,
                path,
                subsong: 0,
                start_frame: 0,
            }
        }

        fn send(&self, command: DecodeCommand) {
            self.commands.send(command).unwrap();
        }

        /// The events up to and including the first that `last` accepts.
        fn events_until(&self, last: impl Fn(&DecodeEvent) -> bool) -> Vec<DecodeEvent> {
            let mut events = Vec::new();
            loop {
                let event = self
                    .events
                    .recv_timeout(WAIT)
                    .expect("the decode thread reports within the wait");
                let done = last(&event);
                events.push(event);
                if done {
                    return events;
                }
            }
        }

        /// Reads until the stream has ended, and returns all the audio and all
        /// the markers written.
        fn stream(&mut self) -> (Vec<f32>, Vec<StreamMarker>) {
            let mut audio = Vec::new();
            let mut markers = Vec::new();
            let deadline = Instant::now() + WAIT;
            while !matches!(markers.last(), Some(StreamMarker::EndOfStream { .. })) {
                assert!(
                    Instant::now() < deadline,
                    "the stream did not end: {markers:?}"
                );
                audio.extend(self.read_all());
                match self.markers.pop() {
                    Ok(marker) => markers.push(marker),
                    Err(_) => thread::sleep(Duration::from_millis(1)),
                }
            }
            audio.extend(self.read_all());
            (audio, markers)
        }

        fn read_all(&mut self) -> Vec<f32> {
            let count = self.decoded.slots();
            self.decoded
                .read_chunk(count)
                .unwrap()
                .into_iter()
                .collect()
        }

        /// Reads exactly `samples` samples, waiting for them to arrive.
        fn read(&mut self, samples: usize) -> Vec<f32> {
            let mut audio = Vec::with_capacity(samples);
            let deadline = Instant::now() + WAIT;
            while audio.len() < samples {
                assert!(
                    Instant::now() < deadline,
                    "only {} samples arrived",
                    audio.len()
                );
                let count = self.decoded.slots().min(samples - audio.len());
                if count == 0 {
                    thread::sleep(Duration::from_millis(1));
                } else {
                    audio.extend(self.decoded.read_chunk(count).unwrap());
                }
            }
            audio
        }
    }

    fn pcm(sample_rate: u32, channels: u16, bits: u16, samples: &[i32]) -> Vec<u8> {
        let header = sxpcm::Header {
            sample_rate,
            channels,
            bits_per_sample: bits,
            frames: (samples.len() / usize::from(channels)) as u64,
            tags: Vec::new(),
            picture: None,
        };
        sxpcm::write_file(&header, samples)
    }

    /// Stereo samples, frame by frame, that range over all of `bits`.
    fn stereo_ramp(bits: u16, frames: usize) -> Vec<i32> {
        let top = (1i32 << (bits - 1)) - 1;
        (0..frames as i32)
            .flat_map(|frame| [top - (frame * 3) % top, (frame * 5) % top - top])
            .collect()
    }

    /// Where two streams of audio first differ, or `None` when they are the
    /// same. Compared this way so that a failure names one position and does
    /// not print both streams.
    fn first_difference(actual: &[f32], expected: &[f32]) -> Option<String> {
        if actual.len() != expected.len() {
            return Some(format!(
                "{} samples, expected {}",
                actual.len(),
                expected.len()
            ));
        }
        actual
            .iter()
            .zip(expected)
            .position(|(actual, expected)| actual != expected)
            .map(|index| format!("sample {index}: {} and {}", actual[index], expected[index]))
    }

    fn as_f32(samples: &[i32], bits: u16) -> Vec<f32> {
        samples
            .iter()
            .map(|sample| sxpcm::sample_to_f32(*sample, bits))
            .collect()
    }

    fn tone() -> Vec<u8> {
        sxtone::write_file(&[sxtone::Subsong {
            period_at_48k: 96,
            amplitude: 0.5,
        }])
    }

    /// What the tone fixture renders, frame by frame, for stereo.
    fn tone_frames(sample_rate: u32, frames: usize) -> Vec<f32> {
        let subsong = sxtone::parse(&tone()).unwrap()[0];
        (0..frames as u64)
            .flat_map(|frame| [sxtone::sample(subsong, sample_rate, frame); 2])
            .collect()
    }

    fn failure_of(events: &[DecodeEvent]) -> Option<&TrackFailure> {
        events.iter().find_map(|event| match event {
            DecodeEvent::TrackFailed { failure, .. } => Some(failure),
            _ => None,
        })
    }

    fn is_end_of(track: u64) -> impl Fn(&DecodeEvent) -> bool {
        move |event| {
            matches!(
                event,
                DecodeEvent::TrackDecoded { track: ended } | DecodeEvent::TrackFailed { track: ended, .. }
                    if *ended == track
            )
        }
    }

    // nornheim: SOFT-13/AC16
    #[test]
    fn sixteen_bit_file_in_the_output_format_reaches_the_buffer_bit_for_bit() {
        let mut rig = rig(RigOptions::default());
        let samples = stereo_ramp(16, 5000);
        let track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &samples));

        rig.send(DecodeCommand::Play(track));

        assert_eq!(
            first_difference(&rig.stream().0, &as_f32(&samples, 16)),
            None
        );
    }

    // nornheim: SOFT-13/AC16
    #[test]
    fn twenty_four_bit_file_in_the_output_format_reaches_the_buffer_bit_for_bit() {
        let mut rig = rig(RigOptions::default());
        let samples = stereo_ramp(24, 5000);
        let track = rig.track("a.sxpcm", &pcm(48_000, 2, 24, &samples));

        rig.send(DecodeCommand::Play(track));

        assert_eq!(
            first_difference(&rig.stream().0, &as_f32(&samples, 24)),
            None
        );
    }

    // nornheim: SOFT-13/AC8
    #[test]
    fn file_at_another_rate_arrives_at_the_output_rate() {
        let mut rig = rig(RigOptions::default());
        let track = rig.track("a.sxpcm", &pcm(44_100, 2, 16, &stereo_ramp(16, 4410)));

        rig.send(DecodeCommand::Play(track));

        // A tenth of a second, which at 48 kHz stereo is 9600 samples.
        assert_eq!(rig.stream().0.len(), 9600);
    }

    // nornheim: SOFT-13/AC8
    #[test]
    fn mono_file_arrives_in_both_channels_of_a_stereo_output() {
        let mut rig = rig(RigOptions::default());
        let track = rig.track("a.sxpcm", &pcm(48_000, 1, 16, &[8192, 16384]));

        rig.send(DecodeCommand::Play(track));

        assert_eq!(rig.stream().0, [0.25, 0.25, 0.5, 0.5]);
    }

    // nornheim: SOFT-13/AC10
    #[test]
    fn synthesizing_decoder_is_given_the_output_format_and_its_audio_arrives_sample_for_sample() {
        let format = PipelineFormat {
            sample_rate: 96_000,
            channels: 2,
        };
        let mut rig = rig(RigOptions {
            format,
            ..RigOptions::default()
        });
        let track = rig.track("a.sxtone", &tone());

        rig.send(DecodeCommand::Play(track));

        assert_eq!(
            first_difference(&rig.read(20_000), &tone_frames(96_000, 10_000)),
            None
        );
    }

    // nornheim: SOFT-13/AC11
    #[test]
    fn source_without_a_length_keeps_producing_audio() {
        let mut rig = rig(RigOptions {
            buffer_frames: 4096,
            ..RigOptions::default()
        });
        let track = rig.track("a.sxtone", &tone());

        rig.send(DecodeCommand::Play(track));

        // Ten seconds of audio, read through a buffer that holds a fraction
        // of a second.
        assert_eq!(
            rig.read(960_000)[950_000..],
            tone_frames(48_000, 480_000)[950_000..]
        );
    }

    // nornheim: SOFT-13
    #[test]
    fn opened_track_is_reported_with_its_decoder_and_format() {
        let mut rig = rig(RigOptions::default());
        let track = rig.track("a.sxpcm", &pcm(44_100, 1, 16, &[1, 2, 3]));

        rig.send(DecodeCommand::Play(track));

        let events = rig.events_until(|event| matches!(event, DecodeEvent::TrackOpened { .. }));
        let DecodeEvent::TrackOpened {
            track,
            decoder,
            info,
            ..
        } = &events[0]
        else {
            unreachable!()
        };
        assert_eq!(
            (*track, decoder.as_str(), info.sample_rate, info.frames),
            (1, Fixture::PcmDecoder.id(), 44_100, Some(3))
        );
    }

    // nornheim: SOFT-13/AC14
    #[test]
    fn file_is_opened_and_its_decoder_created_on_the_decode_thread() {
        let mut rig = rig(RigOptions::default());
        let track = rig.track("a.sxpcm", &pcm(48_000, 1, 16, &[1]));

        rig.send(DecodeCommand::Play(track));

        let events = rig.events_until(|event| matches!(event, DecodeEvent::TrackOpened { .. }));
        assert!(matches!(
            &events[0],
            DecodeEvent::TrackOpened { thread, .. } if thread == THREAD_NAME
        ));
    }

    // nornheim: SOFT-13
    #[test]
    fn track_decoded_to_its_end_is_reported_as_decoded() {
        let mut rig = rig(RigOptions::default());
        let track = rig.track("a.sxpcm", &pcm(48_000, 1, 16, &[1, 2, 3]));

        rig.send(DecodeCommand::Play(track));

        let events = rig.events_until(is_end_of(1));
        assert_eq!(events.last(), Some(&DecodeEvent::TrackDecoded { track: 1 }));
    }

    // nornheim: SOFT-16/AC7
    #[test]
    fn next_track_follows_the_current_one_without_a_frame_between_them() {
        let mut rig = rig(RigOptions::default());
        let first = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &[100, 200, 300, 400]));
        let second = rig.track("b.sxpcm", &pcm(48_000, 2, 16, &[500, 600]));

        rig.send(DecodeCommand::Play(first));
        rig.send(DecodeCommand::SetNext(Some(second)));
        // The first track may be decoded to its end before the decode
        // thread hears what follows it; the stream then ends once after
        // each track. Waiting for the second to end makes the audio
        // complete either way before it is read.
        rig.events_until(is_end_of(2));

        assert_eq!(rig.stream().0, as_f32(&[100, 200, 300, 400, 500, 600], 16));
    }

    // nornheim: SOFT-16
    #[test]
    fn markers_place_each_track_at_its_frames_in_the_stream() {
        // A buffer smaller than the first track: the track cannot be decoded
        // to its end until the stream is read below, which is after the
        // decode thread has been told what follows it. Otherwise the stream
        // could end between the two tracks, which is another sequence of
        // markers.
        let mut rig = rig(RigOptions {
            buffer_frames: 1,
            ..RigOptions::default()
        });
        let first = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &[100, 200, 300, 400]));
        let second = rig.track("b.sxpcm", &pcm(48_000, 2, 16, &[500, 600]));

        rig.send(DecodeCommand::Play(first));
        rig.send(DecodeCommand::SetNext(Some(second)));

        assert_eq!(
            rig.stream().1,
            [
                StreamMarker::Flush { at_frame: 0 },
                StreamMarker::TrackStart {
                    at_frame: 0,
                    track: 1,
                    position: 0,
                    tempo: Tempo::UNCHANGED,
                },
                StreamMarker::TrackEnd {
                    at_frame: 2,
                    track: 1
                },
                StreamMarker::TrackStart {
                    at_frame: 2,
                    track: 2,
                    position: 0,
                    tempo: Tempo::UNCHANGED,
                },
                StreamMarker::TrackEnd {
                    at_frame: 3,
                    track: 2
                },
                StreamMarker::EndOfStream { at_frame: 3 },
            ]
        );
    }

    // nornheim: SOFT-16/AC10
    #[test]
    fn track_started_part_way_is_decoded_from_that_position() {
        let mut rig = rig(RigOptions::default());
        let samples = stereo_ramp(16, 1000);
        let mut track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &samples));
        track.start_frame = 400;

        rig.send(DecodeCommand::Play(track));

        assert_eq!(
            first_difference(&rig.stream().0, &as_f32(&samples[800..], 16)),
            None
        );
    }

    // nornheim: SOFT-16/AC10
    #[test]
    fn track_started_part_way_is_marked_with_its_position() {
        let mut rig = rig(RigOptions::default());
        let mut track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 1000)));
        track.start_frame = 400;

        rig.send(DecodeCommand::Play(track));

        assert_eq!(
            rig.stream().1[1],
            StreamMarker::TrackStart {
                at_frame: 0,
                track: 1,
                position: 400,
                tempo: Tempo::UNCHANGED,
            }
        );
    }

    // nornheim: SOFT-16/AC10
    #[test]
    fn start_position_in_a_file_at_another_rate_is_converted_to_the_files_rate() {
        let mut rig = rig(RigOptions::default());
        let mut track = rig.track("a.sxpcm", &pcm(24_000, 2, 16, &stereo_ramp(16, 1000)));
        // 480 frames at the pipeline's 48 kHz are 240 frames of the file,
        // which leaves 760 of them: 1520 at 48 kHz.
        track.start_frame = 480;

        rig.send(DecodeCommand::Play(track));

        assert_eq!(rig.stream().0.len(), 1520 * 2);
    }

    // nornheim: SOFT-16
    #[test]
    fn source_that_cannot_seek_starts_at_its_beginning_when_asked_to_start_part_way() {
        let mut rig = rig(RigOptions::default());
        let mut track = rig.track("a.sxtone", &tone());
        track.start_frame = 5000;

        rig.send(DecodeCommand::Play(track));

        assert_eq!(
            first_difference(&rig.read(2000), &tone_frames(48_000, 1000)),
            None
        );
    }

    // nornheim: SOFT-16
    #[test]
    fn playing_another_track_marks_what_was_written_to_be_thrown_away() {
        let mut rig = rig(RigOptions {
            buffer_frames: 1024,
            ..RigOptions::default()
        });
        let first = rig.track("a.sxtone", &tone());
        let second = rig.track("b.sxpcm", &pcm(48_000, 2, 16, &[8192, 8192]));
        rig.send(DecodeCommand::Play(first));
        rig.read(4000);

        rig.send(DecodeCommand::Play(second));

        let (_, markers) = rig.stream();
        let flushes: Vec<&StreamMarker> = markers
            .iter()
            .filter(|marker| matches!(marker, StreamMarker::Flush { at_frame } if *at_frame > 0))
            .collect();
        assert_eq!(flushes.len(), 1);
    }

    // nornheim: SOFT-16
    #[test]
    fn stopping_marks_the_end_of_the_stream_at_the_flush_point() {
        let mut rig = rig(RigOptions {
            buffer_frames: 1024,
            ..RigOptions::default()
        });
        let track = rig.track("a.sxtone", &tone());
        rig.send(DecodeCommand::Play(track));
        rig.read(4000);

        rig.send(DecodeCommand::Stop);

        let (_, markers) = rig.stream();
        let [
            ..,
            StreamMarker::Flush { at_frame: flushed },
            StreamMarker::EndOfStream { at_frame: ended },
        ] = markers.as_slice()
        else {
            panic!("the stream ends with a flush and an end: {markers:?}");
        };
        assert_eq!(flushed, ended);
    }

    // nornheim: SOFT-16/AC7
    #[test]
    fn next_track_given_after_the_current_one_was_decoded_follows_it_all_the_same() {
        let mut rig = rig(RigOptions::default());
        let first = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &[100, 200, 300, 400]));
        let second = rig.track("b.sxpcm", &pcm(48_000, 2, 16, &[500, 600]));
        rig.send(DecodeCommand::Play(first));
        rig.events_until(is_end_of(1));

        rig.send(DecodeCommand::SetNext(Some(second)));
        rig.events_until(is_end_of(2));

        assert_eq!(rig.read_all(), as_f32(&[100, 200, 300, 400, 500, 600], 16));
    }

    // nornheim: SOFT-16
    #[test]
    fn next_track_given_after_a_stop_is_not_played() {
        let mut rig = rig(RigOptions::default());
        let first = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &[100, 200, 300, 400]));
        let second = rig.track("b.sxpcm", &pcm(48_000, 2, 16, &[500, 600]));
        rig.send(DecodeCommand::Play(first));
        rig.events_until(is_end_of(1));
        rig.send(DecodeCommand::Stop);

        rig.send(DecodeCommand::SetNext(Some(second.clone())));
        rig.send(DecodeCommand::Play(second));

        // The second track is opened once, by the play, not by the set-next
        // before it as well.
        let opened = rig
            .events_until(is_end_of(2))
            .into_iter()
            .filter(|event| matches!(event, DecodeEvent::TrackOpened { track: 2, .. }))
            .count();
        assert_eq!(opened, 1);
    }

    // nornheim: SOFT-16/AC7
    #[test]
    fn tracks_of_different_rates_join_at_the_output_rate() {
        let mut rig = rig(RigOptions::default());
        let first = rig.track("a.sxpcm", &pcm(44_100, 2, 16, &stereo_ramp(16, 4410)));
        let second = rig.track("b.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 100)));

        rig.send(DecodeCommand::Play(first));
        rig.send(DecodeCommand::SetNext(Some(second)));
        // The first track may be decoded to its end before the decode
        // thread hears what follows it; the stream then ends once after
        // each track. Waiting for the second to end makes the audio
        // complete either way before it is read.
        rig.events_until(is_end_of(2));

        // The first track is 4800 frames at the output rate; the second
        // follows it untouched.
        assert_eq!(
            first_difference(&rig.stream().0[9600..], &as_f32(&stereo_ramp(16, 100), 16)),
            None
        );
    }

    // nornheim: SOFT-13
    #[test]
    fn missing_file_fails_the_track_as_a_file_error() {
        let rig = rig(RigOptions::default());
        let track = TrackRequest {
            id: 7,
            path: rig.directory.path().join("gone.sxpcm"),
            subsong: 0,
            start_frame: 0,
        };

        rig.send(DecodeCommand::Play(track));

        let events = rig.events_until(is_end_of(7));
        assert!(matches!(failure_of(&events), Some(TrackFailure::File(_))));
    }

    // nornheim: SOFT-13
    #[test]
    fn file_no_decoder_accepts_fails_the_track_as_no_decoder() {
        let mut rig = rig(RigOptions::default());
        let track = rig.track("notes.txt", b"just text");

        rig.send(DecodeCommand::Play(track));

        let events = rig.events_until(is_end_of(1));
        assert_eq!(failure_of(&events), Some(&TrackFailure::NoDecoder));
    }

    // nornheim: SOFT-13/AC12
    #[test]
    fn open_refused_by_the_decoder_fails_the_track_with_the_decoders_error() {
        let mut rig = rig(RigOptions {
            faulty_params: vec![ParamValue::Choice(faulty_decoder::Mode::OpenFails.choice())],
            ..RigOptions::default()
        });
        let track = rig.track("a.sxfault", b"");

        rig.send(DecodeCommand::Play(track));

        let events = rig.events_until(is_end_of(1));
        assert_eq!(
            failure_of(&events),
            Some(&TrackFailure::Open(DecodeError::Plugin(
                PluginError::BadData("fixture: open fails".into())
            )))
        );
    }

    fn faulty_after(mode: faulty_decoder::Mode, good_frames: i32) -> Vec<ParamValue> {
        vec![
            ParamValue::Choice(mode.choice()),
            ParamValue::Integer(0),
            ParamValue::Integer(good_frames),
        ]
    }

    // nornheim: SOFT-13/AC12
    #[test]
    fn error_mid_track_fails_the_track_with_the_decoders_error() {
        let mut rig = rig(RigOptions {
            faulty_params: faulty_after(faulty_decoder::Mode::ErrorMidTrack, 100),
            ..RigOptions::default()
        });
        let track = rig.track("a.sxfault", b"");

        rig.send(DecodeCommand::Play(track));

        let events = rig.events_until(is_end_of(1));
        assert_eq!(
            failure_of(&events),
            Some(&TrackFailure::Decode(DecodeError::Plugin(
                PluginError::BadData("fixture: error mid-track".into())
            )))
        );
    }

    // nornheim: SOFT-13/AC12
    #[test]
    fn audio_decoded_before_a_fault_is_followed_directly_by_the_next_track() {
        let mut rig = rig(RigOptions {
            faulty_params: faulty_after(faulty_decoder::Mode::ErrorMidTrack, 100),
            ..RigOptions::default()
        });
        let failing = rig.track("a.sxfault", b"");
        let following = rig.track("b.sxpcm", &pcm(48_000, 2, 16, &[8192, 8192]));

        rig.send(DecodeCommand::Play(failing));
        rig.send(DecodeCommand::SetNext(Some(following)));
        // The failing track may end before the decode thread hears what
        // follows it, in which case the stream ends once after each track.
        // Waiting for the second track to end makes the stream complete
        // either way before it is read.
        rig.events_until(is_end_of(2));

        let mut expected = vec![faulty_decoder::SAMPLE; 200];
        expected.extend([0.25, 0.25]);
        assert_eq!(rig.stream().0, expected);
    }

    // nornheim: SOFT-13/AC12
    #[test]
    fn trap_mid_track_fails_the_track_as_a_trap() {
        let mut rig = rig(RigOptions {
            faulty_params: faulty_after(faulty_decoder::Mode::TrapMidTrack, 100),
            ..RigOptions::default()
        });
        let track = rig.track("a.sxfault", b"");

        rig.send(DecodeCommand::Play(track));

        let events = rig.events_until(is_end_of(1));
        assert!(matches!(
            failure_of(&events),
            Some(TrackFailure::Decode(DecodeError::Failed(Failure::Trap(_))))
        ));
    }

    // nornheim: SOFT-13/AC12
    #[test]
    fn malformed_block_fails_the_track_as_a_malformed_block() {
        let mut rig = rig(RigOptions {
            faulty_params: faulty_after(faulty_decoder::Mode::MalformedBlock, 100),
            ..RigOptions::default()
        });
        let track = rig.track("a.sxfault", b"");

        rig.send(DecodeCommand::Play(track));

        let events = rig.events_until(is_end_of(1));
        assert!(matches!(
            failure_of(&events),
            Some(TrackFailure::Decode(DecodeError::MalformedBlock { .. }))
        ));
    }

    // nornheim: SOFT-13/AC12
    #[test]
    fn decode_call_that_does_not_return_fails_the_track_with_its_time_limit() {
        let limit = Duration::from_millis(50);
        let mut rig = rig(RigOptions {
            faulty_params: faulty_after(faulty_decoder::Mode::Hang, 100),
            decode_limit: limit,
            ..RigOptions::default()
        });
        let track = rig.track("a.sxfault", b"");

        rig.send(DecodeCommand::Play(track));

        let events = rig.events_until(is_end_of(1));
        assert_eq!(
            failure_of(&events),
            Some(&TrackFailure::Decode(DecodeError::Failed(
                Failure::TimeLimit { limit }
            )))
        );
    }

    // nornheim: SOFT-13/AC12
    #[test]
    fn next_track_given_after_one_failed_to_open_follows_the_current_track() {
        // A buffer too small for the first track, so that it is still being
        // decoded while the next one is replaced.
        let mut rig = rig(RigOptions {
            buffer_frames: 1024,
            ..RigOptions::default()
        });
        let first_samples = stereo_ramp(16, 20_000);
        let first = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &first_samples));
        let failing = rig.track("notes.txt", b"just text");
        let following = rig.track("b.sxpcm", &pcm(48_000, 2, 16, &[8192, 8192]));

        rig.send(DecodeCommand::Play(first));
        rig.send(DecodeCommand::SetNext(Some(failing)));
        rig.events_until(is_end_of(2));
        rig.send(DecodeCommand::SetNext(Some(following)));

        let mut expected = as_f32(&first_samples, 16);
        expected.extend([0.25, 0.25]);
        assert_eq!(first_difference(&rig.stream().0, &expected), None);
    }

    // nornheim: SOFT-13/AC17
    #[test]
    fn decoder_slower_than_real_time_with_the_buffer_empty_is_reported_by_name() {
        let mut rig = rig(RigOptions {
            // Enough work per frame that a block takes longer to decode than
            // it lasts.
            faulty_params: vec![
                ParamValue::Choice(faulty_decoder::Mode::Slow.choice()),
                ParamValue::Integer(40_000),
                ParamValue::Integer(0),
            ],
            decode_limit: Duration::from_secs(120),
            ..RigOptions::default()
        });
        let track = rig.track("a.sxfault", b"");

        rig.send(DecodeCommand::Play(track));

        let slow = loop {
            // The reader takes everything at once, as a starved render thread would.
            rig.read_all();
            match rig.events.recv_timeout(Duration::from_millis(5)) {
                Ok(DecodeEvent::DecoderSlow { decoder, speed, .. }) => {
                    break (decoder, speed < 1.0);
                }
                Ok(DecodeEvent::TrackDecoded { .. }) => panic!("the track ended without a report"),
                _ => {}
            }
        };
        assert_eq!(slow, (Fixture::FaultyDecoder.id().to_owned(), true));
    }

    // nornheim: SOFT-64/AC2
    #[test]
    fn file_at_double_tempo_reaches_the_buffer_as_the_stretcher_gives_it() {
        let mut rig = rig(RigOptions {
            stretch: stretching(2.0, 0),
            ..RigOptions::default()
        });
        let samples = stereo_ramp(16, 10_000);
        let track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &samples));

        rig.send(DecodeCommand::Play(track));

        assert_eq!(
            first_difference(&rig.stream().0, &stretched(&as_f32(&samples, 16), 2.0)),
            None
        );
    }

    // nornheim: SOFT-64/AC2
    #[test]
    fn file_at_half_tempo_reaches_the_buffer_in_twice_as_many_frames() {
        let mut rig = rig(RigOptions {
            stretch: stretching(0.5, 0),
            ..RigOptions::default()
        });
        let track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 10_000)));

        rig.send(DecodeCommand::Play(track));

        assert_eq!(rig.stream().0.len(), 20_000 * 2);
    }

    // nornheim: SOFT-64/AC1
    #[test]
    fn file_with_a_stretcher_chosen_and_the_rate_unchanged_reaches_the_buffer_bit_for_bit() {
        let mut rig = rig(RigOptions {
            stretch: stretching(1.0, 0),
            ..RigOptions::default()
        });
        let samples = stereo_ramp(16, 10_000);
        let track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &samples));

        rig.send(DecodeCommand::Play(track));

        assert_eq!(
            first_difference(&rig.stream().0, &as_f32(&samples, 16)),
            None
        );
    }

    // nornheim: SOFT-64/AC4
    #[test]
    fn markers_place_each_track_where_its_stretched_audio_is_in_the_stream() {
        // A small buffer, so that what follows is known before the first
        // track has been decoded: see the test of markers without a
        // stretcher.
        let mut rig = rig(RigOptions {
            buffer_frames: 1,
            stretch: stretching(2.0, 0),
            ..RigOptions::default()
        });
        let first = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 1000)));
        let second = rig.track("b.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 600)));
        let tempo = Tempo::of(2.0);

        rig.send(DecodeCommand::Play(first));
        rig.send(DecodeCommand::SetNext(Some(second)));

        assert_eq!(
            rig.stream().1,
            [
                StreamMarker::Flush { at_frame: 0 },
                StreamMarker::TrackStart {
                    at_frame: 0,
                    track: 1,
                    position: 0,
                    tempo,
                },
                StreamMarker::TrackEnd {
                    at_frame: 500,
                    track: 1
                },
                StreamMarker::TrackStart {
                    at_frame: 500,
                    track: 2,
                    position: 0,
                    tempo,
                },
                StreamMarker::TrackEnd {
                    at_frame: 800,
                    track: 2
                },
                StreamMarker::EndOfStream { at_frame: 800 },
            ]
        );
    }

    // nornheim: SOFT-64/AC4
    #[test]
    fn markers_are_placed_alike_by_a_stretcher_that_holds_audio_back() {
        let mut rig = rig(RigOptions {
            buffer_frames: 1,
            stretch: stretching(2.0, 300),
            ..RigOptions::default()
        });
        let first = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 1000)));
        let second = rig.track("b.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 600)));

        rig.send(DecodeCommand::Play(first));
        rig.send(DecodeCommand::SetNext(Some(second)));

        let at_frames: Vec<u64> = rig
            .stream()
            .1
            .iter()
            .map(|marker| match *marker {
                StreamMarker::Flush { at_frame }
                | StreamMarker::TrackStart { at_frame, .. }
                | StreamMarker::TrackEnd { at_frame, .. }
                | StreamMarker::EndOfStream { at_frame } => at_frame,
            })
            .collect();
        assert_eq!(at_frames, [0, 0, 500, 500, 800, 800]);
    }

    // nornheim: SOFT-64/AC5
    #[test]
    fn two_tracks_at_a_tempo_join_as_the_stretcher_gives_their_audio_joined() {
        let mut rig = rig(RigOptions {
            buffer_frames: 1,
            stretch: stretching(0.5, 0),
            ..RigOptions::default()
        });
        let first_samples = stereo_ramp(16, 1001);
        let second_samples = stereo_ramp(16, 600);
        let first = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &first_samples));
        let second = rig.track("b.sxpcm", &pcm(48_000, 2, 16, &second_samples));

        rig.send(DecodeCommand::Play(first));
        rig.send(DecodeCommand::SetNext(Some(second)));

        let joined = [first_samples, second_samples].concat();
        assert_eq!(
            first_difference(&rig.stream().0, &stretched(&as_f32(&joined, 16), 0.5)),
            None
        );
    }

    // nornheim: SOFT-64/AC7
    #[test]
    fn audio_a_stretcher_holds_back_is_delivered_at_the_end_of_the_stream() {
        let mut rig = rig(RigOptions {
            stretch: stretching(2.0, 3000),
            ..RigOptions::default()
        });
        let samples = stereo_ramp(16, 10_000);
        let track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &samples));

        rig.send(DecodeCommand::Play(track));

        assert_eq!(
            first_difference(&rig.stream().0, &stretched(&as_f32(&samples, 16), 2.0)),
            None
        );
    }

    // nornheim: SOFT-64/AC6
    #[test]
    fn track_started_part_way_at_a_tempo_is_stretched_from_that_position() {
        let mut rig = rig(RigOptions {
            stretch: stretching(2.0, 0),
            ..RigOptions::default()
        });
        let samples = stereo_ramp(16, 10_000);
        let mut track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &samples));
        track.start_frame = 4000;

        rig.send(DecodeCommand::Play(track));

        assert_eq!(
            first_difference(
                &rig.stream().0,
                &stretched(&as_f32(&samples[8000..], 16), 2.0)
            ),
            None
        );
    }

    // nornheim: SOFT-64/AC6
    #[test]
    fn track_started_part_way_at_a_tempo_is_marked_with_its_position_and_the_tempo() {
        let mut rig = rig(RigOptions {
            stretch: stretching(2.0, 0),
            ..RigOptions::default()
        });
        let mut track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 10_000)));
        track.start_frame = 4000;

        rig.send(DecodeCommand::Play(track));

        assert_eq!(
            rig.stream().1[1],
            StreamMarker::TrackStart {
                at_frame: 0,
                track: 1,
                position: 4000,
                tempo: Tempo::of(2.0),
            }
        );
    }

    // nornheim: SOFT-65/AC1
    #[test]
    fn stretcher_that_traps_is_reported_by_name_as_trapped() {
        let mut rig = rig(RigOptions {
            stretch: faulty_stretching(faulty_stretcher::Mode::Trap, 0),
            ..RigOptions::default()
        });
        let track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 10_000)));

        rig.send(DecodeCommand::Play(track));
        let events = rig.events_until(is_end_of(1));

        assert!(matches!(
            stretcher_failure(&events),
            Some((plugin, StageError::Stretch(StretchError::Failed(Failure::Trap(_)))))
                if plugin == Fixture::FaultyStretcher.id()
        ));
    }

    // nornheim: SOFT-65/AC2
    #[test]
    fn stretcher_call_that_does_not_return_is_reported_with_its_time_limit() {
        let limit = Duration::from_millis(100);
        let mut rig = rig(RigOptions {
            stretch: faulty_stretching(faulty_stretcher::Mode::Hang, 0).map(|stretching| {
                Stretching {
                    times: StretcherTimeLimits {
                        process: limit,
                        ..StretcherTimeLimits::default()
                    },
                    ..stretching
                }
            }),
            ..RigOptions::default()
        });
        let track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 10_000)));

        rig.send(DecodeCommand::Play(track));
        let events = rig.events_until(is_end_of(1));

        assert_eq!(
            stretcher_failure(&events),
            Some((
                Fixture::FaultyStretcher.id(),
                &StageError::Stretch(StretchError::Failed(Failure::TimeLimit { limit }))
            ))
        );
    }

    // nornheim: SOFT-65/AC3
    #[test]
    fn stretcher_that_returns_part_of_a_frame_is_reported_with_the_malformed_block() {
        let mut rig = rig(RigOptions {
            stretch: faulty_stretching(faulty_stretcher::Mode::PartFrame, 0),
            ..RigOptions::default()
        });
        // One block of the decoder's, which at double tempo comes back as
        // 2048 frames less a sample.
        let track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 4096)));

        rig.send(DecodeCommand::Play(track));
        let events = rig.events_until(is_end_of(1));

        assert_eq!(
            stretcher_failure(&events),
            Some((
                Fixture::FaultyStretcher.id(),
                &StageError::Stretch(StretchError::MalformedBlock(Malformed::PartFrame {
                    samples: 4095,
                    channels: 2
                }))
            ))
        );
    }

    // nornheim: SOFT-65/AC3
    #[test]
    fn stretcher_whose_position_goes_backwards_is_reported_with_both_positions() {
        let mut rig = rig(RigOptions {
            stretch: faulty_stretching(faulty_stretcher::Mode::PositionBackwards, 8192),
            ..RigOptions::default()
        });
        let track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 20_000)));

        rig.send(DecodeCommand::Play(track));
        let events = rig.events_until(is_end_of(1));

        assert_eq!(
            stretcher_failure(&events),
            Some((
                Fixture::FaultyStretcher.id(),
                &StageError::Stretch(StretchError::MalformedBlock(Malformed::PositionBackwards {
                    position: 0.0,
                    previous: 4096.0
                }))
            ))
        );
    }

    // nornheim: SOFT-65/AC6
    #[test]
    fn file_reaches_the_buffer_bit_for_bit_when_the_stretcher_fails_at_its_first_block() {
        let mut rig = rig(RigOptions {
            stretch: faulty_stretching(faulty_stretcher::Mode::Trap, 0),
            ..RigOptions::default()
        });
        let samples = stereo_ramp(16, 10_000);
        let track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &samples));

        rig.send(DecodeCommand::Play(track));

        assert_eq!(
            first_difference(&rig.stream().0, &as_f32(&samples, 16)),
            None
        );
    }

    // nornheim: SOFT-65/AC1
    #[test]
    fn audio_from_where_the_stretcher_failed_is_the_file_from_that_frame_on() {
        let mut rig = rig(RigOptions {
            stretch: faulty_stretching(faulty_stretcher::Mode::Trap, 8192),
            ..RigOptions::default()
        });
        let samples = stereo_ramp(16, 20_000);
        let track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &samples));

        rig.send(DecodeCommand::Play(track));

        // The first 8192 frames at double tempo, then the file as it is.
        let all = as_f32(&samples, 16);
        let expected = [stretched(&all[..8192 * 2], 2.0), all[8192 * 2..].to_vec()].concat();
        assert_eq!(first_difference(&rig.stream().0, &expected), None);
    }

    // nornheim: SOFT-65/AC1
    #[test]
    fn track_is_marked_as_going_on_at_its_own_tempo_from_where_the_stretcher_failed() {
        let mut rig = rig(RigOptions {
            stretch: faulty_stretching(faulty_stretcher::Mode::Trap, 8192),
            ..RigOptions::default()
        });
        let track = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 20_000)));

        rig.send(DecodeCommand::Play(track));

        // 8192 frames of the file took 4096 frames of the stream.
        assert_eq!(
            rig.stream().1[2],
            StreamMarker::TrackStart {
                at_frame: 4096,
                track: 1,
                position: 8192,
                tempo: Tempo::UNCHANGED,
            }
        );
    }

    // nornheim: SOFT-65/AC6
    #[test]
    fn track_played_after_the_stretcher_failed_reaches_the_buffer_bit_for_bit() {
        let mut rig = rig(RigOptions {
            stretch: faulty_stretching(faulty_stretcher::Mode::Trap, 0),
            ..RigOptions::default()
        });
        let first = rig.track("a.sxpcm", &pcm(48_000, 2, 16, &stereo_ramp(16, 5_000)));
        rig.send(DecodeCommand::Play(first));
        rig.stream();
        let samples = stereo_ramp(16, 9_000);
        let second = rig.track("b.sxpcm", &pcm(48_000, 2, 16, &samples));

        rig.send(DecodeCommand::Play(second));

        assert_eq!(
            first_difference(&rig.stream().0, &as_f32(&samples, 16)),
            None
        );
    }

    // nornheim: SOFT-65/AC5
    #[test]
    fn stretcher_slower_than_real_time_with_the_buffer_empty_is_reported_by_name() {
        let mut rig = rig(RigOptions {
            // Read as it is written, so that the buffer is empty.
            buffer_frames: 4096,
            stretch: Some(Stretching {
                fixture: Fixture::FaultyStretcher,
                params: vec![
                    ParamValue::Choice(faulty_stretcher::Mode::Slow.choice()),
                    ParamValue::Integer(60_000),
                    ParamValue::Integer(0),
                ],
                tempo: 2.0,
                pitch: 1.0,
                times: StretcherTimeLimits {
                    process: Duration::from_secs(120),
                    ..StretcherTimeLimits::default()
                },
            }),
            ..RigOptions::default()
        });
        let track = rig.track("a.sxtone", &tone());
        rig.send(DecodeCommand::Play(track));

        let deadline = Instant::now() + WAIT;
        let slow = loop {
            assert!(Instant::now() < deadline, "the stretcher was not reported");
            rig.read_all();
            if let Ok(DecodeEvent::StretcherSlow { plugin, .. }) =
                rig.events.recv_timeout(Duration::from_millis(5))
            {
                break plugin;
            }
        };

        assert_eq!(slow, Fixture::FaultyStretcher.id());
    }
}
