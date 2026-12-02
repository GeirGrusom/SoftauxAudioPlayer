//! The render thread: runs the DSP chain ahead of the device.
//!
//! It takes converted audio from the decoded-audio buffer in blocks, passes
//! each block through the chain, and writes the result to the rendered-audio
//! buffer, which the device callback reads. It sleeps while that buffer is
//! full. Because it runs ahead of the device, a slow plugin spends buffered
//! audio before it causes a dropout.
//!
//! The thread never performs I/O and never compiles, instantiates or frees a
//! plugin instance. What the chain no longer needs goes back to the control
//! thread through a queue. Everything it shares with other threads is a
//! lock-free queue or an atomic.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{Relaxed, SeqCst},
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use softaux_platform::thread_priority::promote_current_thread;
use softaux_plugin_host::dsp::ParamChange;

use crate::chain::{Chain, ChainEvent, ChainLoad, ChainUpdate, Mark, Retired, Source};
use crate::decode::{PipelineFormat, StreamMarker};
use crate::output::OutputControls;

/// The name of the render thread.
pub const THREAD_NAME: &str = "render";

/// The default largest block passed to plugins.
pub const DEFAULT_BLOCK_FRAMES: usize = 1024;

/// How long the thread sleeps when it has nothing to do: the rendered-audio
/// buffer is full, or there is no audio to render.
const IDLE_WAIT: Duration = Duration::from_millis(1);

/// How long it sleeps at a time while the device is closed. Nothing takes
/// audio then, and what there is to do is to take commands, which can wait
/// this long: opening the device again takes longer.
const CLOSED_WAIT: Duration = Duration::from_millis(20);

/// Chain updates that can wait while an earlier one is still being applied.
const HELD_UPDATES: usize = 8;

/// Markers the render thread keeps in hand while the audio they refer to is
/// still ahead of it.
const MARKERS_AHEAD: usize = 256;

/// Frames of output between two measurements of how fast the decoded stream
/// goes by: long enough to even out the blocks an effect works in.
const RATE_FRAMES: u64 = 4096;

/// What the control thread tells the render thread.
pub enum RenderCommand {
    /// Make the chain this. Applied in the order given.
    SetChain(Box<ChainUpdate>),
    /// A parameter change for one slot, passed to its plugin with the next
    /// block.
    Param { slot: u64, change: ParamChange },
    /// Hand back every slot and end the thread.
    Shutdown,
}

/// What the render thread reports besides what the chain reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderEvent {
    /// A marker from the decode thread, with the frame of the rendered stream
    /// at which it will be heard: where the audio it belongs to comes out of
    /// the chain.
    Marker {
        marker: StreamMarker,
        at_output_frame: u64,
    },
    /// The stream has ended and the chain's tail has been rendered. Nothing
    /// follows `at_output_frame` until more audio is decoded.
    StreamEnded { at_output_frame: u64 },
    /// Audio from before a skip, seek or stop has been thrown away. What is
    /// rendered from `at_output_frame` on is from after it; markers reported
    /// earlier for later frames no longer hold.
    Flushed { at_output_frame: u64 },
}

/// Figures the render thread publishes.
#[derive(Debug, Default)]
pub struct RenderStatus {
    /// Frames written to the rendered-audio buffer since the thread started.
    frames_rendered: AtomicU64,
    /// The chain's latency in frames.
    latency_frames: AtomicU64,
    /// Whether the thread got real-time scheduling.
    real_time: AtomicBool,
    /// The chain's load, as bits of an `f32`.
    chain_load: AtomicU32,
    /// The slot taking the most time and its load, as bits of an `f32`. The
    /// id is `u64::MAX` when the chain is empty.
    slowest_slot: AtomicU64,
    slowest_load: AtomicU32,
    /// The render thread has room for audio and none has been decoded.
    waiting_for_decoder: AtomicBool,
    /// The same, kept set until it is taken: the thread has been short of
    /// decoded audio at some time since.
    waited_for_decoder: AtomicBool,
    /// Frames waiting in the decoded-audio buffer when the render thread
    /// last looked.
    decoded_frames: AtomicU64,
    /// Where the chain has got to: a frame of the rendered stream, the
    /// frame of the decoded stream that is heard there, and how many frames
    /// of the decoded stream go by for each frame rendered, as bits of an
    /// `f32`. Written together; `anchor_writes` is odd while they are.
    anchor_writes: AtomicU64,
    anchor_rendered: AtomicU64,
    anchor_decoded: AtomicU64,
    anchor_rate: AtomicU32,
}

impl RenderStatus {
    pub fn frames_rendered(&self) -> u64 {
        self.frames_rendered.load(Relaxed)
    }

    /// How much decoded audio the render thread had waiting for it when it
    /// last looked: its margin against a decoder that falls behind.
    pub fn decoded_frames(&self) -> u64 {
        self.decoded_frames.load(Relaxed)
    }

    pub fn latency_frames(&self) -> u64 {
        self.latency_frames.load(Relaxed)
    }

    pub fn is_real_time(&self) -> bool {
        self.real_time.load(Relaxed)
    }

    /// The three figures are read together by another thread, so they are
    /// written and read in one order for all threads, with a count around
    /// them that tells a reader whether it read while they were written.
    fn publish_anchor(&self, rendered: u64, decoded: u64, rate: f32) {
        self.anchor_writes.fetch_add(1, SeqCst);
        self.anchor_rendered.store(rendered, SeqCst);
        self.anchor_decoded.store(decoded, SeqCst);
        self.anchor_rate.store(rate.to_bits(), SeqCst);
        self.anchor_writes.fetch_add(1, SeqCst);
    }

    /// The frame of the decoded stream that is heard at a frame of the
    /// rendered stream, by what the chain's effects have read and written.
    /// With no effect that changes how fast audio plays, the two go by
    /// frame for frame.
    pub fn decoded_at(&self, rendered_frame: u64) -> u64 {
        let (rendered, decoded, rate) = loop {
            let before = self.anchor_writes.load(SeqCst);
            let read = (
                self.anchor_rendered.load(SeqCst),
                self.anchor_decoded.load(SeqCst),
                f32::from_bits(self.anchor_rate.load(SeqCst)),
            );
            // Read while nothing was being written.
            if before.is_multiple_of(2) && self.anchor_writes.load(SeqCst) == before {
                break read;
            }
            std::hint::spin_loop();
        };
        let apart = rendered_frame as f64 - rendered as f64;
        (decoded as f64 + apart * f64::from(rate)).round().max(0.0) as u64
    }

    fn publish_load(&self, load: ChainLoad) {
        self.chain_load.store(load.total.to_bits(), Relaxed);
        let (id, slot_load) = load.slowest.unwrap_or((u64::MAX, 0.0));
        self.slowest_slot.store(id, Relaxed);
        self.slowest_load.store(slot_load.to_bits(), Relaxed);
    }

    /// How hard the chain worked on the latest blocks.
    pub fn chain_load(&self) -> ChainLoad {
        let id = self.slowest_slot.load(Relaxed);
        ChainLoad {
            total: f32::from_bits(self.chain_load.load(Relaxed)),
            slowest: (id != u64::MAX)
                .then(|| (id, f32::from_bits(self.slowest_load.load(Relaxed)))),
        }
    }

    /// Whether the render thread is short of decoded audio.
    pub fn is_waiting_for_decoder(&self) -> bool {
        self.waiting_for_decoder.load(Relaxed)
    }

    /// Whether the render thread has been short of decoded audio since this
    /// was last asked.
    pub fn take_waited_for_decoder(&self) -> bool {
        self.waited_for_decoder.swap(false, Relaxed)
    }
}

/// What the render thread works with.
pub struct RenderSetup {
    pub format: PipelineFormat,
    /// The largest block passed to plugins.
    pub block_frames: usize,
    /// How long one plugin call may take before it is aborted. Shorter than
    /// the rendered-audio buffer, so that a plugin that does not return is
    /// taken out before the buffer runs dry.
    pub call_limit: Duration,
    pub decoded: rtrb::Consumer<f32>,
    pub markers: rtrb::Consumer<StreamMarker>,
    pub rendered: rtrb::Producer<f32>,
    pub commands: rtrb::Consumer<RenderCommand>,
    pub retired: rtrb::Producer<Retired>,
    pub chain_events: rtrb::Producer<ChainEvent>,
    pub events: rtrb::Producer<RenderEvent>,
    pub status: Arc<RenderStatus>,
    pub output: Arc<OutputControls>,
}

/// Starts the render thread. It runs until it is told to shut down or its
/// command queue is abandoned.
pub fn spawn(setup: RenderSetup) -> JoinHandle<()> {
    thread::Builder::new()
        .name(THREAD_NAME.into())
        .spawn(move || {
            let priority =
                promote_current_thread(setup.block_frames as u32, setup.format.sample_rate);
            setup
                .status
                .real_time
                .store(priority.is_real_time(), Relaxed);
            Renderer::new(setup).run();
            // Real-time scheduling ends with the thread.
            drop(priority);
        })
        .expect("the render thread starts")
}

struct Renderer {
    channels: usize,
    block_frames: usize,
    chain: Chain,
    decoded: rtrb::Consumer<f32>,
    markers: rtrb::Consumer<StreamMarker>,
    rendered: rtrb::Producer<f32>,
    commands: rtrb::Consumer<RenderCommand>,
    events: rtrb::Producer<RenderEvent>,
    status: Arc<RenderStatus>,
    output: Arc<OutputControls>,
    /// One block, the channels of each frame next to each other.
    block: Vec<f32>,
    /// Chain updates waiting for the one before them to be applied.
    #[allow(
        clippy::vec_box,
        reason = "an update arrives boxed and is handed back boxed to be freed on the control thread; unboxing it here would free its box on the render thread"
    )]
    held: Vec<Box<ChainUpdate>>,
    /// Markers read from the queue that lie ahead of the frames consumed, in
    /// order.
    ahead: VecDeque<StreamMarker>,
    /// The place the chain was at when how fast the decoded stream goes by
    /// was last measured: a frame of the rendered stream and the frame of
    /// the decoded stream heard there. None until the chain has said where
    /// it is, at the start and after a flush.
    measured_at: Option<(u64, u64)>,
    /// Frames of the decoded stream that go by for each frame rendered.
    rate: f32,
    /// The device callback is to be told that audio is flowing, once the
    /// first block after a track start has been written.
    announce_audio: bool,
    /// No audio has gone through the chain since it was last empty: before
    /// the first track, after the end of a stream, and after a flush. An
    /// edit of the chain then takes effect at once, without fades.
    at_rest: bool,
    /// Frames taken from the decoded-audio buffer.
    frames_consumed: u64,
    /// The decoded stream ends at this frame.
    ends_at: Option<u64>,
    /// Frames of tail still to render after the end of the stream.
    tail_remaining: Option<usize>,
    /// The rendered-audio buffer has been at least half full since audio
    /// started flowing. Until then a low buffer is the buffer filling up, not
    /// the chain falling behind.
    was_filled: bool,
}

impl Renderer {
    fn new(setup: RenderSetup) -> Self {
        let channels = usize::from(setup.format.channels.max(1));
        Self {
            channels,
            block_frames: setup.block_frames,
            chain: Chain::new(
                setup.format.sample_rate,
                channels,
                setup.block_frames,
                setup.call_limit,
                setup.retired,
                setup.chain_events,
            ),
            decoded: setup.decoded,
            markers: setup.markers,
            rendered: setup.rendered,
            commands: setup.commands,
            events: setup.events,
            status: setup.status,
            output: setup.output,
            block: vec![0.0; setup.block_frames * channels],
            held: Vec::with_capacity(HELD_UPDATES),
            ahead: VecDeque::with_capacity(MARKERS_AHEAD),
            measured_at: None,
            rate: 1.0,
            announce_audio: false,
            at_rest: true,
            frames_consumed: 0,
            ends_at: None,
            tail_remaining: None,
            was_filled: false,
        }
    }

    fn run(mut self) {
        loop {
            if !self.handle_commands() {
                self.chain.clear();
                return;
            }
            if !self.render_block() {
                thread::sleep(if self.output.device_is_closed() {
                    CLOSED_WAIT
                } else {
                    IDLE_WAIT
                });
            }
        }
    }

    /// Returns false when the thread should end.
    fn handle_commands(&mut self) -> bool {
        if self.commands.is_abandoned() {
            return false;
        }
        while let Ok(command) = self.commands.pop() {
            match command {
                RenderCommand::SetChain(update) => {
                    if self.held.len() < HELD_UPDATES {
                        self.held.push(update);
                    }
                    // Beyond that the update is dropped here. The control
                    // thread sends one update at a time, so this is not
                    // reached in practice.
                }
                RenderCommand::Param { slot, change } => self.chain.set_param(slot, change),
                RenderCommand::Shutdown => return false,
            }
        }
        if !self.chain.is_updating() && !self.held.is_empty() {
            let update = self.held.remove(0);
            self.chain.apply(update);
            if self.at_rest {
                self.chain.settle();
            }
            self.publish_latency();
        }
        true
    }

    fn publish_latency(&self) {
        self.status
            .latency_frames
            .store(self.chain.latency_frames() as u64, Relaxed);
    }

    fn report(&mut self, event: RenderEvent) {
        // A full queue means nobody is reading; the event is lost before the
        // render thread is made to wait.
        let _ = self.events.push(event);
    }

    fn position_of(marker: StreamMarker) -> u64 {
        match marker {
            StreamMarker::Flush { at_frame }
            | StreamMarker::TrackStart { at_frame, .. }
            | StreamMarker::TrackEnd { at_frame, .. }
            | StreamMarker::EndOfStream { at_frame } => at_frame,
        }
    }

    /// Throws away the decoded audio from before the latest flush marker, if
    /// there is one. Returns false while audio that has to go has not all
    /// been taken from the buffer yet.
    fn flush_if_marked(&mut self) -> bool {
        while self.ahead.len() < MARKERS_AHEAD {
            match self.markers.pop() {
                Ok(marker) => self.ahead.push_back(marker),
                Err(_) => break,
            }
        }
        let Some(index) = self
            .ahead
            .iter()
            .rposition(|marker| matches!(marker, StreamMarker::Flush { .. }))
        else {
            return true;
        };
        let flush_at = Self::position_of(self.ahead[index]);

        // The decode thread wrote everything before the flush point before it
        // placed the marker, so it is all in the buffer or already taken.
        let to_discard = flush_at.saturating_sub(self.frames_consumed) as usize;
        let available = self.decoded.slots() / self.channels;
        let discard = to_discard.min(available);
        if let Ok(chunk) = self.decoded.read_chunk(discard * self.channels) {
            chunk.commit_all();
            self.frames_consumed += discard as u64;
        }
        if discard < to_discard {
            return false;
        }

        // Markers from before the flush refer to audio that is gone.
        self.ahead.drain(..=index);
        self.chain.reset();
        self.rest();
        self.ends_at = None;
        self.tail_remaining = None;
        self.was_filled = false;
        let at_output_frame = self.status.frames_rendered();
        // What is rendered from here on is from where the decoded stream
        // now stands, behind by the chain's latency. The chain says where
        // it is with its next block.
        self.measured_at = None;
        self.status.publish_anchor(
            at_output_frame + self.chain.latency_frames() as u64,
            self.frames_consumed,
            self.rate,
        );
        self.output.flush_to(at_output_frame);
        self.report(RenderEvent::Flushed { at_output_frame });
        true
    }

    /// Reports what has come out of the chain: the markers, each with the
    /// frame of the rendered stream it belongs at, and where the decoded
    /// stream has got to.
    fn report_arrived(&mut self) {
        while let Some((at_output_frame, mark)) = self.chain.take_arrived() {
            match mark {
                Mark::Marker(marker) => self.report(RenderEvent::Marker {
                    marker,
                    at_output_frame,
                }),
                Mark::Decoded(decoded) => {
                    match self.measured_at {
                        None => self.measured_at = Some((at_output_frame, decoded)),
                        Some((measured_rendered, measured_decoded)) => {
                            let rendered = at_output_frame.saturating_sub(measured_rendered);
                            if rendered >= RATE_FRAMES {
                                self.rate = decoded.saturating_sub(measured_decoded) as f32
                                    / rendered as f32;
                                self.measured_at = Some((at_output_frame, decoded));
                            }
                        }
                    }
                    self.status
                        .publish_anchor(at_output_frame, decoded, self.rate);
                }
            }
        }
    }

    /// Renders one block if there is audio for it and room for the result.
    /// Returns false when there was nothing to do.
    fn render_block(&mut self) -> bool {
        if !self.flush_if_marked() {
            return false;
        }
        if self.rendered.slots() < self.block_frames * self.channels {
            return false;
        }
        let available = self.decoded.slots() / self.channels;
        self.status.decoded_frames.store(available as u64, Relaxed);

        // Less than half the rendered-audio buffer left to play: the chain
        // is not keeping up, whatever the reason.
        let capacity = self.rendered.buffer().capacity();
        let under_pressure = self.rendered.slots() > capacity / 2 && self.was_filled;
        if self.rendered.slots() <= capacity / 2 {
            self.was_filled = true;
        }

        let mut feed = Feed {
            channels: self.channels,
            decoded: &mut self.decoded,
            ahead: &mut self.ahead,
            frames_consumed: &mut self.frames_consumed,
            ends_at: &mut self.ends_at,
            tail_remaining: &mut self.tail_remaining,
            // What is still inside the chain when the stream has ended, in
            // delay lines and tails, is brought out by feeding it silence.
            tail_frames: self.chain.latency_frames() + self.chain.tail_frames(),
            announce_audio: &mut self.announce_audio,
            place_due: true,
            took_audio: false,
            waiting: false,
        };
        let frames = self.chain.pull(
            &mut feed,
            &mut self.block,
            self.block_frames,
            under_pressure,
        );
        let (took_audio, waiting) = (feed.took_audio, feed.waiting);
        if took_audio {
            self.at_rest = false;
        }
        self.report_arrived();

        if frames == 0 {
            if self.ends_at == Some(self.frames_consumed) && self.tail_remaining == Some(0) {
                self.status.waiting_for_decoder.store(false, Relaxed);
                self.finish_stream();
            } else if waiting {
                self.status.waiting_for_decoder.store(true, Relaxed);
                self.status.waited_for_decoder.store(true, Relaxed);
            }
            // An effect may have taken audio in and given none out yet.
            return took_audio;
        }
        self.status.waiting_for_decoder.store(false, Relaxed);

        let load = self.chain.load();
        self.status.publish_load(load);
        let samples = frames * self.channels;
        let chunk = self
            .rendered
            .write_chunk_uninit(samples)
            .expect("room for a whole block was checked before rendering");
        chunk.fill_from_iter(self.block[..samples].iter().copied());
        self.status
            .frames_rendered
            .fetch_add(frames as u64, Relaxed);
        if self.announce_audio {
            // Only now, with audio in the buffer, is an empty buffer a
            // dropout and not the wait for the first block.
            self.announce_audio = false;
            self.output.set_expecting_audio(true);
        }
        self.publish_latency();
        true
    }

    /// Reports the end of the stream, once.
    /// Notes that the chain is empty of audio, and ends the fades of an
    /// edit that was in hand.
    fn rest(&mut self) {
        self.at_rest = true;
        self.chain.settle();
        self.publish_latency();
    }

    fn finish_stream(&mut self) {
        // Nothing more comes out of the chain: what was still on its way
        // through it belongs where its output ends.
        self.chain.release_marks();
        self.report_arrived();
        self.rest();
        self.ends_at = None;
        self.tail_remaining = None;
        self.was_filled = false;
        self.output.set_expecting_audio(false);
        let at_output_frame = self.status.frames_rendered();
        self.report(RenderEvent::StreamEnded { at_output_frame });
    }
}

/// The decoded-audio buffer as the chain takes from it: the audio, the
/// markers at their frames, and silence after the end of the stream for as
/// long as the chain's tail is.
struct Feed<'a> {
    channels: usize,
    decoded: &'a mut rtrb::Consumer<f32>,
    ahead: &'a mut VecDeque<StreamMarker>,
    frames_consumed: &'a mut u64,
    ends_at: &'a mut Option<u64>,
    tail_remaining: &'a mut Option<usize>,
    /// Frames of silence to give once the stream has ended.
    tail_frames: usize,
    announce_audio: &'a mut bool,
    /// Where the decoded stream stands has not been marked yet for this
    /// block.
    place_due: bool,
    /// Audio of the stream was taken.
    took_audio: bool,
    /// More was wanted than has been decoded.
    waiting: bool,
}

impl Source for Feed<'_> {
    fn pull(&mut self, into: &mut [f32], frames: usize) -> usize {
        // Up to the next marker and no further, so that it is handed over
        // at its frame.
        let to_marker = self
            .ahead
            .front()
            .map(|marker| Renderer::position_of(*marker).saturating_sub(*self.frames_consumed));
        let frames = to_marker.map_or(frames, |to_marker| frames.min(to_marker as usize));
        let available = self.decoded.slots() / self.channels;
        if available > 0 {
            let frames = frames.min(available);
            let chunk = self
                .decoded
                .read_chunk(frames * self.channels)
                .expect("no more than the slots just counted are read");
            let (first, second) = chunk.as_slices();
            for (sample, read) in into.iter_mut().zip(first.iter().chain(second)) {
                *sample = *read;
            }
            chunk.commit_all();
            *self.frames_consumed += frames as u64;
            self.took_audio |= frames > 0;
            frames
        } else if *self.ends_at == Some(*self.frames_consumed) {
            let remaining = *self.tail_remaining.get_or_insert(self.tail_frames);
            let frames = frames.min(remaining);
            into[..frames * self.channels].fill(0.0);
            *self.tail_remaining = Some(remaining - frames);
            frames
        } else {
            // Waiting for the decode thread.
            self.waiting = true;
            0
        }
    }

    fn take_mark(&mut self) -> Option<Mark> {
        let reached = self
            .ahead
            .front()
            .is_some_and(|marker| Renderer::position_of(*marker) <= *self.frames_consumed);
        if reached {
            let marker = self.ahead.pop_front()?;
            match marker {
                StreamMarker::EndOfStream { at_frame } => *self.ends_at = Some(at_frame),
                StreamMarker::TrackStart { .. } => {
                    // Audio follows, whatever was said before.
                    *self.ends_at = None;
                    *self.tail_remaining = None;
                    *self.announce_audio = true;
                }
                StreamMarker::TrackEnd { .. } | StreamMarker::Flush { .. } => {}
            }
            return Some(Mark::Marker(marker));
        }
        if self.place_due {
            self.place_due = false;
            return Some(Mark::Decoded(*self.frames_consumed));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use softaux_plugin_host::dsp::{DspInstance, DspTimeLimits, ParamValue, StreamConfig};
    use softaux_plugin_host::engine;
    use softaux_plugin_host::host_state::Assets;
    use softaux_plugin_host::manifest::PluginKind;
    use softaux_plugin_host::sandbox::{InstanceConfig, PluginRuntime};
    use softaux_test_fixtures::Fixture;
    use softaux_test_fixtures::model::gain;
    use wasmtime::component::Component;

    use super::*;
    use crate::chain::{PreparedSlot, UpdateEntry};
    use crate::stretch::Tempo;

    const MONO: PipelineFormat = PipelineFormat {
        sample_rate: 48_000,
        channels: 1,
    };
    const BLOCK: usize = 256;
    const WAIT: Duration = Duration::from_secs(20);

    /// A render thread with the far ends of its buffers and queues.
    struct Rig {
        runtime: PluginRuntime,
        format: PipelineFormat,
        decoded: rtrb::Producer<f32>,
        markers: rtrb::Producer<StreamMarker>,
        rendered: rtrb::Consumer<f32>,
        commands: rtrb::Producer<RenderCommand>,
        retired: rtrb::Consumer<Retired>,
        events: rtrb::Consumer<RenderEvent>,
        status: Arc<RenderStatus>,
        output: Arc<OutputControls>,
        thread: Option<JoinHandle<()>>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = self.commands.push(RenderCommand::Shutdown);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn rig(format: PipelineFormat) -> Rig {
        let (decoded, decoded_out) = rtrb::RingBuffer::new(1 << 18);
        let (markers, markers_out) = rtrb::RingBuffer::new(64);
        let (rendered_in, rendered) = rtrb::RingBuffer::new(1 << 18);
        let (commands, commands_out) = rtrb::RingBuffer::new(64);
        let (retired_in, retired) = rtrb::RingBuffer::new(64);
        let (chain_events, _chain_events_out) = rtrb::RingBuffer::new(64);
        let (events_in, events) = rtrb::RingBuffer::new(64);
        let status = Arc::new(RenderStatus::default());
        let output = Arc::new(OutputControls::new(1.0));
        let thread = spawn(RenderSetup {
            format,
            block_frames: BLOCK,
            call_limit: Duration::from_secs(5),
            decoded: decoded_out,
            markers: markers_out,
            rendered: rendered_in,
            commands: commands_out,
            retired: retired_in,
            chain_events,
            events: events_in,
            status: Arc::clone(&status),
            output: Arc::clone(&output),
        });
        Rig {
            runtime: PluginRuntime::new(engine::new().unwrap()).unwrap(),
            format,
            decoded,
            markers,
            rendered,
            commands,
            retired,
            events,
            status,
            output,
            thread: Some(thread),
        }
    }

    impl Rig {
        fn gain_slot(&self, id: u64, gain: f32) -> Box<PreparedSlot> {
            let component =
                Component::new(self.runtime.engine(), Fixture::Gain.component()).unwrap();
            let channels = usize::from(self.format.channels);
            let instance = DspInstance::prepare(
                &self.runtime,
                &component,
                InstanceConfig {
                    kind: PluginKind::Dsp,
                    plugin: None,
                    memory_ceiling: 64 * 1024 * 1024,
                    assets: Assets::none(),
                },
                StreamConfig {
                    sample_rate: self.format.sample_rate,
                    channels: channels as u32,
                    max_block_frames: BLOCK as u32,
                    max_output_frames: BLOCK as u32,
                },
                &[ParamValue::Number(gain)],
                DspTimeLimits::default(),
            )
            .unwrap();
            Box::new(PreparedSlot::new(id, instance, channels, BLOCK))
        }

        /// Sets the chain and waits until the render thread has taken it.
        fn set_chain(&mut self, entries: Vec<UpdateEntry>) {
            let update = Box::new(ChainUpdate { entries });
            assert!(self.commands.push(RenderCommand::SetChain(update)).is_ok());
            let deadline = Instant::now() + WAIT;
            loop {
                assert!(Instant::now() < deadline, "the chain was not taken");
                match self.retired.pop() {
                    Ok(Retired::Update(_)) => return,
                    Ok(Retired::Slot(_)) => {}
                    Err(_) => thread::sleep(Duration::from_millis(1)),
                }
            }
        }

        fn feed(&mut self, samples: &[f32]) {
            for sample in samples {
                self.decoded.push(*sample).unwrap();
            }
        }

        /// Reads exactly `samples` samples of rendered audio.
        fn read(&mut self, samples: usize) -> Vec<f32> {
            let mut audio = Vec::with_capacity(samples);
            let deadline = Instant::now() + WAIT;
            while audio.len() < samples {
                assert!(
                    Instant::now() < deadline,
                    "only {} samples were rendered",
                    audio.len()
                );
                match self.rendered.pop() {
                    Ok(sample) => audio.push(sample),
                    Err(_) => thread::sleep(Duration::from_millis(1)),
                }
            }
            audio
        }

        /// The events up to and including the first that `last` accepts.
        fn events_until(&mut self, last: impl Fn(&RenderEvent) -> bool) -> Vec<RenderEvent> {
            let mut events = Vec::new();
            let deadline = Instant::now() + WAIT;
            loop {
                assert!(Instant::now() < deadline, "events so far: {events:?}");
                match self.events.pop() {
                    Ok(event) => {
                        let done = last(&event);
                        events.push(event);
                        if done {
                            return events;
                        }
                    }
                    Err(_) => thread::sleep(Duration::from_millis(1)),
                }
            }
        }
    }

    fn signal(frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|frame| ((frame % 97) as f32 - 48.0) / 64.0)
            .collect()
    }

    fn is_stream_ended(event: &RenderEvent) -> bool {
        matches!(event, RenderEvent::StreamEnded { .. })
    }

    // nornheim: SOFT-14/AC8
    #[test]
    fn audio_passes_from_the_decoded_buffer_to_the_rendered_buffer_through_an_empty_chain() {
        let mut rig = rig(MONO);

        rig.feed(&signal(3000));

        assert_eq!(rig.read(3000), signal(3000));
    }

    // nornheim: SOFT-14/AC8
    #[test]
    fn stereo_audio_keeps_each_channel_in_its_place_through_the_render_thread() {
        let mut rig = rig(PipelineFormat {
            sample_rate: 48_000,
            channels: 2,
        });
        // Left counts up, right is constant, frame by frame.
        let frames: Vec<f32> = (0..1000)
            .flat_map(|frame| [frame as f32 / 1000.0, -0.5])
            .collect();

        rig.feed(&frames);

        assert_eq!(rig.read(2000), frames);
    }

    // nornheim: SOFT-14/AC8
    #[test]
    fn slot_added_before_any_audio_processes_the_audio_from_its_first_frame() {
        let mut rig = rig(MONO);
        let slot = rig.gain_slot(1, 0.5);
        rig.set_chain(vec![UpdateEntry {
            id: 1,
            bypassed: false,
            slot: Some(slot),
        }]);
        let input = signal(2000);

        rig.feed(&input);

        assert_eq!(rig.read(2000), gain::reference(&input, 1, 0.5));
    }

    // nornheim: SOFT-14/AC8
    #[test]
    fn audio_is_processed_by_the_plugin_in_the_chain() {
        let mut rig = rig(MONO);
        let slot = rig.gain_slot(1, 0.5);
        rig.set_chain(vec![UpdateEntry {
            id: 1,
            bypassed: true,
            slot: Some(slot),
        }]);
        rig.set_chain(vec![UpdateEntry {
            id: 1,
            bypassed: false,
            slot: None,
        }]);
        // Silence while the slot fades in, then the signal.
        let input = [vec![0.0; 2048], signal(2000)].concat();

        rig.feed(&input);

        assert_eq!(
            rig.read(4048)[2048..],
            gain::reference(&input, 1, 0.5)[2048..]
        );
    }

    // nornheim: SOFT-14/AC18
    #[test]
    fn latency_published_is_that_of_the_chain() {
        let mut rig = rig(MONO);
        let slot = rig.gain_slot(1, 0.5);

        rig.set_chain(vec![UpdateEntry {
            id: 1,
            bypassed: false,
            slot: Some(slot),
        }]);

        assert_eq!(rig.status.latency_frames(), gain::LATENCY_FRAMES as u64);
    }

    // nornheim: SOFT-14
    #[test]
    fn frames_rendered_counts_the_frames_written() {
        let mut rig = rig(MONO);
        rig.feed(&signal(3000));
        rig.read(3000);

        assert_eq!(rig.status.frames_rendered(), 3000);
    }

    // nornheim: SOFT-16/AC12
    #[test]
    fn marker_is_reported_at_its_position_plus_the_chains_latency() {
        let mut rig = rig(MONO);
        let slot = rig.gain_slot(1, 0.5);
        rig.set_chain(vec![UpdateEntry {
            id: 1,
            bypassed: false,
            slot: Some(slot),
        }]);
        let marker = StreamMarker::TrackStart {
            at_frame: 100,
            track: 4,
            position: 0,
            tempo: Tempo::UNCHANGED,
        };
        rig.markers.push(marker).unwrap();

        rig.feed(&signal(1000));

        let events = rig.events_until(|event| matches!(event, RenderEvent::Marker { .. }));
        assert_eq!(
            events,
            [RenderEvent::Marker {
                marker,
                at_output_frame: 100 + gain::LATENCY_FRAMES as u64,
            }]
        );
    }

    // nornheim: SOFT-14/AC19
    #[test]
    fn tail_of_the_chain_is_rendered_after_the_end_of_the_stream() {
        let mut rig = rig(MONO);
        let slot = rig.gain_slot(1, 1.0);
        rig.set_chain(vec![UpdateEntry {
            id: 1,
            bypassed: false,
            slot: Some(slot),
        }]);
        // Silence while the slot fades in, then one click as the last frame.
        let mut input = vec![0.0; 2048];
        input[2047] = 1.0;
        rig.feed(&input);
        rig.markers
            .push(StreamMarker::EndOfStream { at_frame: 2048 })
            .unwrap();

        let rendered = rig.read(2048 + gain::LATENCY_FRAMES + gain::TAIL_FRAMES);

        // The click comes out after the latency, and its echo a tail later:
        // both lie beyond the end of the decoded stream.
        assert_eq!(
            (
                rendered[2047 + gain::LATENCY_FRAMES],
                rendered[2047 + gain::LATENCY_FRAMES + gain::TAIL_FRAMES]
            ),
            (1.0, gain::ECHO_LEVEL)
        );
    }

    // nornheim: SOFT-14/AC19
    #[test]
    fn end_of_the_stream_is_reported_after_the_tail_with_the_frames_rendered() {
        let mut rig = rig(MONO);
        let slot = rig.gain_slot(1, 1.0);
        rig.set_chain(vec![UpdateEntry {
            id: 1,
            bypassed: false,
            slot: Some(slot),
        }]);
        rig.feed(&vec![0.0; 2048]);
        rig.markers
            .push(StreamMarker::EndOfStream { at_frame: 2048 })
            .unwrap();

        let events = rig.events_until(is_stream_ended);

        assert_eq!(
            events.last(),
            Some(&RenderEvent::StreamEnded {
                at_output_frame: (2048 + gain::LATENCY_FRAMES + gain::TAIL_FRAMES) as u64,
            })
        );
    }

    // nornheim: SOFT-14
    #[test]
    fn device_is_told_that_no_more_audio_is_coming_when_the_stream_has_ended() {
        let mut rig = rig(MONO);
        rig.feed(&signal(500));
        rig.markers
            .push(StreamMarker::EndOfStream { at_frame: 500 })
            .unwrap();
        rig.events_until(is_stream_ended);
        let mut callback = crate::output::DeviceCallback::new(
            std::mem::replace(&mut rig.rendered, rtrb::RingBuffer::new(1).1),
            rtrb::RingBuffer::new(8).0,
            Arc::clone(&rig.output),
            48_000,
            1,
        );
        let mut device_buffer = vec![0.0f32; 600];

        softaux_platform::audio_device::OutputCallback::render(
            &mut callback,
            softaux_platform::audio_device::OutputBuffer::F32(&mut device_buffer),
            softaux_platform::audio_device::CallbackTiming::now(),
        );

        // The last frames play at full level and are followed by silence:
        // the end of the stream is not treated as the buffer running dry.
        assert_eq!(device_buffer, [signal(500), vec![0.0; 100]].concat());
    }

    // nornheim: SOFT-16/AC10
    #[test]
    fn audio_from_before_a_flush_marker_is_not_rendered() {
        let mut rig = rig(MONO);
        // The reader is slower than the writer here: all of this is in the
        // decoded-audio buffer before the render thread sees the marker.
        let old = vec![0.5; 3000];
        let new = signal(1000);
        rig.markers
            .push(StreamMarker::Flush { at_frame: 3000 })
            .unwrap();
        rig.feed(&old);
        rig.feed(&new);

        let events = rig.events_until(|event| matches!(event, RenderEvent::Flushed { .. }));
        let RenderEvent::Flushed { at_output_frame } = events[events.len() - 1] else {
            unreachable!()
        };

        // Whatever was rendered before the flush is to be skipped by the
        // device; what follows the flush point is the new audio.
        let rendered = rig.read(at_output_frame as usize + 1000);
        assert_eq!(rendered[at_output_frame as usize..], new);
    }

    // nornheim: SOFT-16/AC10
    #[test]
    fn device_callback_is_told_to_skip_what_was_rendered_before_a_flush() {
        let mut rig = rig(MONO);
        rig.feed(&vec![0.5; 3000]);
        rig.read(3000);
        rig.markers
            .push(StreamMarker::Flush { at_frame: 3000 })
            .unwrap();
        rig.feed(&signal(100));

        rig.events_until(|event| matches!(event, RenderEvent::Flushed { .. }));
        let mut callback = crate::output::DeviceCallback::new(
            rtrb::RingBuffer::new(1).1,
            rtrb::RingBuffer::new(8).0,
            Arc::clone(&rig.output),
            48_000,
            1,
        );
        let mut device_buffer = vec![0.0f32; 16];
        softaux_platform::audio_device::OutputCallback::render(
            &mut callback,
            softaux_platform::audio_device::OutputBuffer::F32(&mut device_buffer),
            softaux_platform::audio_device::CallbackTiming::now(),
        );

        // A callback that has consumed nothing yet is behind the flush point
        // of 3000 frames, so it plays nothing and waits to discard.
        assert_eq!(device_buffer, [0.0; 16]);
    }

    // nornheim: SOFT-16/AC12
    #[test]
    fn marker_after_a_flush_is_reported_at_its_place_in_the_rendered_stream() {
        let mut rig = rig(MONO);
        rig.feed(&vec![0.5; 2000]);
        rig.read(2000);
        rig.markers
            .push(StreamMarker::Flush { at_frame: 5000 })
            .unwrap();
        let start = StreamMarker::TrackStart {
            at_frame: 5000,
            track: 9,
            position: 123,
            tempo: Tempo::UNCHANGED,
        };
        rig.markers.push(start).unwrap();
        // 3000 frames that were decoded but never rendered, then the new track.
        rig.feed(&vec![0.5; 3000]);
        rig.feed(&signal(500));

        let events = rig.events_until(|event| matches!(event, RenderEvent::Marker { .. }));

        // 2000 frames had been rendered; the new track's first frame is the
        // next one.
        assert_eq!(
            events.last(),
            Some(&RenderEvent::Marker {
                marker: start,
                at_output_frame: 2000,
            })
        );
    }

    // nornheim: SOFT-14/AC11
    #[test]
    fn slots_are_handed_back_when_the_render_thread_shuts_down() {
        let mut rig = rig(MONO);
        let slot = rig.gain_slot(5, 0.5);
        rig.set_chain(vec![UpdateEntry {
            id: 5,
            bypassed: false,
            slot: Some(slot),
        }]);

        rig.commands.push(RenderCommand::Shutdown).ok();
        rig.thread.take().unwrap().join().unwrap();

        assert!(matches!(rig.retired.pop(), Ok(Retired::Slot(slot)) if slot.id == 5));
    }
}
