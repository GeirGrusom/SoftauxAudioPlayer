//! The device callback: the last stage of the pipeline, run by the operating
//! system's audio thread.
//!
//! It copies finished audio from the rendered-audio buffer, applies the
//! listener's volume and the track gain, converts to the device's sample
//! format, and nothing else. No plugin code runs here, and nothing here
//! blocks, locks, allocates or performs I/O: its inputs are a lock-free ring
//! buffer and a few atomics, and its outputs are the device buffer, a counter
//! and a lock-free event queue.
//!
//! When the rendered-audio buffer runs dry the callback fades to silence
//! instead of cutting off, reports an underrun, and fades back in once enough
//! audio has arrived.
//!
//! Pausing and seeking are done here too, because only here do they take
//! effect at once. Paused, the callback fades out and stops taking audio, so
//! that both buffers stay as they are and playback resumes where it stopped.
//! On a seek it is told the frame of the rendered stream at which the new
//! audio starts; it fades out, throws away everything before that frame, and
//! fades in with the first audio after it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use softaux_platform::audio_device::{CallbackTiming, OutputBuffer, OutputCallback};

use crate::tap::TapWriter;

/// Length of every fade and gain change. Short enough to feel immediate, long
/// enough not to click.
pub const RAMP: Duration = Duration::from_millis(5);

/// Audio that must be buffered before playback resumes after an underrun.
pub const REFILL: Duration = Duration::from_millis(20);

/// The shortest, default and longest rendered-audio buffer.
pub const MIN_BUFFER: Duration = Duration::from_millis(50);
pub const DEFAULT_BUFFER: Duration = Duration::from_millis(150);
pub const MAX_BUFFER: Duration = Duration::from_millis(500);

/// Frames a rendered-audio buffer of `length` holds at `sample_rate`. The
/// length is brought within the allowed range.
pub fn rendered_buffer_frames(sample_rate: u32, length: Duration) -> usize {
    let length = length.clamp(MIN_BUFFER, MAX_BUFFER);
    (u128::from(sample_rate) * length.as_micros() / 1_000_000) as usize
}

fn frames_in(sample_rate: u32, duration: Duration) -> usize {
    ((u128::from(sample_rate) * duration.as_micros() / 1_000_000) as usize).max(1)
}

/// What the rest of the engine sets for the callback and reads from it.
/// Everything is an atomic: neither side ever waits for the other.
#[derive(Debug)]
pub struct OutputControls {
    volume: AtomicU32,
    track_gain: AtomicU32,
    muted: AtomicBool,
    expecting_audio: AtomicBool,
    paused: AtomicBool,
    device_closed: AtomicBool,
    /// Frames of the rendered stream before this one are not to be played.
    flush_to: AtomicU64,
    frames_played: AtomicU64,
    frames_consumed: AtomicU64,
}

impl OutputControls {
    pub fn new(volume: f32) -> Self {
        Self {
            volume: AtomicU32::new(volume.to_bits()),
            track_gain: AtomicU32::new(1.0f32.to_bits()),
            muted: AtomicBool::new(false),
            expecting_audio: AtomicBool::new(true),
            paused: AtomicBool::new(false),
            device_closed: AtomicBool::new(false),
            flush_to: AtomicU64::new(0),
            frames_played: AtomicU64::new(0),
            frames_consumed: AtomicU64::new(0),
        }
    }

    /// The listener's volume as a linear factor. Takes effect with the next
    /// device buffer.
    pub fn set_volume(&self, volume: f32) {
        self.volume.store(volume.to_bits(), Relaxed);
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Relaxed);
    }

    /// The gain of the playing track, such as its ReplayGain, as a linear
    /// factor.
    pub fn set_track_gain(&self, gain: f32) {
        self.track_gain.store(gain.to_bits(), Relaxed);
    }

    /// Whether more audio is on its way. While it is not (playback stopped, or
    /// the queue has ended), an empty buffer is simply silence and is not
    /// reported as an underrun.
    pub fn set_expecting_audio(&self, expecting: bool) {
        self.expecting_audio.store(expecting, Relaxed);
    }

    /// Pauses or resumes. Paused, the output fades out and no audio is taken
    /// from the rendered-audio buffer.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Relaxed);
    }

    /// Says whether the device stream is closed, as it is a while after
    /// playback has stopped. Nothing takes rendered audio then.
    pub fn set_device_closed(&self, closed: bool) {
        self.device_closed.store(closed, Relaxed);
    }

    pub fn device_is_closed(&self) -> bool {
        self.device_closed.load(Relaxed)
    }

    /// Says that the frames of the rendered stream before `frame` are not to
    /// be played: they are from before a seek. The output fades out, throws
    /// them away, and fades in with the audio from `frame` on.
    pub fn flush_to(&self, frame: u64) {
        self.flush_to.fetch_max(frame, Relaxed);
    }

    /// Frames of audio the listener has been given since the stream was
    /// opened.
    pub fn frames_played(&self) -> u64 {
        self.frames_played.load(Relaxed)
    }

    /// How far into the rendered stream the callback has got: the frames it
    /// has taken from the rendered-audio buffer, played or thrown away. This
    /// is the clock that positions in the stream are measured against.
    pub fn frames_consumed(&self) -> u64 {
        self.frames_consumed.load(Relaxed)
    }

    fn target_gain(&self) -> f32 {
        if self.muted.load(Relaxed) {
            0.0
        } else {
            f32::from_bits(self.volume.load(Relaxed))
                * f32::from_bits(self.track_gain.load(Relaxed))
        }
    }
}

/// What the callback tells the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputEvent {
    /// The rendered-audio buffer ran dry. Output faded to silence.
    Underrun { frames_played: u64 },
    /// Audio is flowing again after an underrun.
    Recovered { frames_played: u64 },
}

/// Triangular dither for conversion to 16 bits: the sum of two uniform random
/// values, each spanning one step. It turns the rounding error, which would
/// otherwise follow the signal, into noise at a constant level.
#[derive(Debug)]
struct Dither {
    state: u32,
}

impl Dither {
    fn new() -> Self {
        Self { state: 0x9E37_79B9 }
    }

    /// A uniform value in -0.5..0.5.
    fn uniform(&mut self) -> f32 {
        // Xorshift: a few shifts per value, no state beyond one word.
        self.state ^= self.state << 13;
        self.state ^= self.state >> 17;
        self.state ^= self.state << 5;
        (self.state >> 8) as f32 / (1u32 << 24) as f32 - 0.5
    }

    /// A value in -1..1 steps with a triangular distribution.
    fn triangular(&mut self) -> f32 {
        self.uniform() + self.uniform()
    }
}

/// A sample type a device takes.
trait DeviceSample: Copy {
    const SILENCE: Self;
    fn from_f32(value: f32, dither: &mut Dither) -> Self;
}

impl DeviceSample for f32 {
    const SILENCE: Self = 0.0;

    fn from_f32(value: f32, _dither: &mut Dither) -> Self {
        value
    }
}

impl DeviceSample for i16 {
    const SILENCE: Self = 0;

    fn from_f32(value: f32, dither: &mut Dither) -> Self {
        let scaled = value * f32::from(i16::MAX) + dither.triangular();
        scaled
            .round()
            .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
    }
}

impl DeviceSample for i32 {
    const SILENCE: Self = 0;

    fn from_f32(value: f32, _dither: &mut Dither) -> Self {
        // 32 bits hold more than a float's precision, so there is no rounding
        // error worth dithering.
        let scaled = f64::from(value) * f64::from(i32::MAX);
        scaled
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    }
}

/// The callback of one output stream.
pub struct DeviceCallback {
    /// Finished audio from the render thread: whole frames, the channels of
    /// each frame next to each other.
    rendered: rtrb::Consumer<f32>,
    events: rtrb::Producer<OutputEvent>,
    controls: Arc<OutputControls>,
    channels: usize,
    ramp_frames: usize,
    refill_frames: usize,
    /// The gain the previous buffer ended at.
    gain: f32,
    /// The output has been faded to silence (by a pause, a seek or an
    /// underrun) and fades in when it resumes.
    silent: bool,
    /// Silent because of an underrun, waiting for the buffer to refill.
    starved: bool,
    /// Frames taken from the rendered-audio buffer so far.
    consumed: u64,
    dither: Dither,
    /// Where a copy of what is played goes, for visualizers.
    tap: Option<TapWriter>,
    /// Frames written to the tap in the current callback.
    tapped: usize,
}

impl DeviceCallback {
    pub fn new(
        rendered: rtrb::Consumer<f32>,
        events: rtrb::Producer<OutputEvent>,
        controls: Arc<OutputControls>,
        sample_rate: u32,
        channels: u16,
    ) -> Self {
        let gain = controls.target_gain();
        Self {
            rendered,
            events,
            controls,
            channels: usize::from(channels.max(1)),
            ramp_frames: frames_in(sample_rate, RAMP),
            refill_frames: frames_in(sample_rate, REFILL),
            gain,
            silent: false,
            starved: false,
            consumed: 0,
            dither: Dither::new(),
            tap: None,
            tapped: 0,
        }
    }

    /// Has the callback copy what it plays into `tap`: every frame it hands
    /// to the device, before the volume is applied, and silence where it
    /// hands the device silence.
    pub fn with_tap(mut self, tap: TapWriter) -> Self {
        self.tap = Some(tap);
        self
    }

    fn report(&mut self, event: OutputEvent) {
        // A full queue means the engine is not reading; the event is lost
        // before the audio thread is made to wait.
        let _ = self.events.push(event);
    }

    /// Takes `frames` frames from the rendered-audio buffer without playing
    /// them.
    fn discard(&mut self, frames: usize) {
        if let Ok(chunk) = self.rendered.read_chunk(frames * self.channels) {
            chunk.commit_all();
            self.took(frames, false);
        }
    }

    fn took(&mut self, frames: usize, played: bool) {
        self.consumed += frames as u64;
        self.controls.frames_consumed.store(self.consumed, Relaxed);
        if played {
            self.controls
                .frames_played
                .fetch_add(frames as u64, Relaxed);
        }
    }

    /// Fades the output to silence over the start of `out`, using the audio
    /// at hand, and fills the rest with silence. Without audio at hand there
    /// is nothing to fade and the buffer is silence.
    fn fade_out<T: DeviceSample>(&mut self, out: &mut [T]) {
        let frames = out.len() / self.channels;
        let available = self.rendered.slots() / self.channels;
        let take = frames.min(available).min(self.ramp_frames);
        if let Ok(chunk) = self.rendered.read_chunk(take * self.channels) {
            let (first, second) = chunk.as_slices();
            for (index, (slot, sample)) in
                out.iter_mut().zip(first.iter().chain(second)).enumerate()
            {
                let (frame, channel) = (index / self.channels, index % self.channels);
                let envelope = (take - 1 - frame) as f32 / take as f32;
                *slot = T::from_f32(*sample * self.gain * envelope, &mut self.dither);
                if let Some(tap) = &mut self.tap {
                    tap.sample(channel, *sample * envelope);
                    if channel + 1 == self.channels {
                        tap.end_frame();
                        self.tapped += 1;
                    }
                }
            }
            chunk.commit_all();
            self.took(take, true);
        }
        out[take * self.channels..].fill(T::SILENCE);
        self.silent = true;
    }

    /// Fills one device buffer, and the tap with what was put in it.
    fn fill<T: DeviceSample>(&mut self, out: &mut [T], timing: CallbackTiming) {
        if let Some(tap) = &mut self.tap {
            tap.mark(timing.heard_at());
        }
        self.tapped = 0;
        self.fill_frames(out);
        // Whatever of the buffer was not audio is silence, for the tap as
        // for the device.
        let frames = out.len() / self.channels;
        if let Some(tap) = &mut self.tap {
            for _ in self.tapped..frames {
                for channel in 0..self.channels {
                    tap.sample(channel, 0.0);
                }
                tap.end_frame();
            }
        }
    }

    fn fill_frames<T: DeviceSample>(&mut self, out: &mut [T]) {
        let frames = out.len() / self.channels;
        let ramp = self.ramp_frames;

        // A seek: what lies before the flush point is thrown away.
        let flush_to = self.controls.flush_to.load(Relaxed);
        if self.consumed < flush_to {
            if self.silent {
                out.fill(T::SILENCE);
            } else {
                self.fade_out(out);
            }
            let available = (self.rendered.slots() / self.channels) as u64;
            self.discard(available.min(flush_to - self.consumed) as usize);
            self.starved = false;
            return;
        }

        if self.controls.paused.load(Relaxed) {
            if self.silent {
                out.fill(T::SILENCE);
            } else {
                self.fade_out(out);
            }
            return;
        }

        let available = self.rendered.slots() / self.channels;
        let expecting = self.controls.expecting_audio.load(Relaxed);
        let target = self.controls.target_gain();

        let mut fade_in = false;
        if self.silent {
            // Resuming needs enough audio that this buffer does not run dry
            // straight away; after an underrun, the refill amount as well.
            let needed = if self.starved {
                (frames + ramp).max(self.refill_frames)
            } else {
                frames + ramp
            };
            if available == 0 || (expecting && available < needed) {
                out.fill(T::SILENCE);
                return;
            }
            fade_in = true;
            self.silent = false;
            if self.starved {
                self.starved = false;
                self.report(OutputEvent::Recovered {
                    frames_played: self.controls.frames_played(),
                });
            }
        }

        // If, after this buffer, less than a fade's worth of audio would be
        // left, the buffer is as good as dry: fade out over the end of what
        // there is, while there is still something to fade.
        let running_dry = expecting && available < frames + ramp;
        let take = frames.min(available);

        let chunk = self
            .rendered
            .read_chunk(take * self.channels)
            .expect("no more than the slots just counted are read");
        let (first, second) = chunk.as_slices();
        let samples = first.iter().chain(second);

        let start_gain = self.gain;
        let mut gain = start_gain;
        let mut envelope = 1.0;
        for (index, (slot, sample)) in out.iter_mut().zip(samples).enumerate() {
            if index % self.channels == 0 {
                let frame = index / self.channels;
                let progress = ((frame + 1) as f32 / ramp as f32).min(1.0);
                gain = start_gain + (target - start_gain) * progress;
                envelope = if fade_in { progress } else { 1.0 };
                if running_dry {
                    envelope *= ((take - 1 - frame) as f32 / ramp as f32).min(1.0);
                }
            }
            *slot = T::from_f32(*sample * gain * envelope, &mut self.dither);
            if let Some(tap) = &mut self.tap {
                let channel = index % self.channels;
                tap.sample(channel, *sample * envelope);
                if channel + 1 == self.channels {
                    tap.end_frame();
                    self.tapped += 1;
                }
            }
        }
        chunk.commit_all();
        out[take * self.channels..].fill(T::SILENCE);

        self.gain = gain;
        self.took(take, true);
        if running_dry {
            self.silent = true;
            self.starved = true;
            self.report(OutputEvent::Underrun {
                frames_played: self.controls.frames_played(),
            });
        }
    }
}

impl OutputCallback for DeviceCallback {
    fn render(&mut self, buffer: OutputBuffer<'_>, timing: CallbackTiming) {
        match buffer {
            OutputBuffer::F32(samples) => self.fill(samples, timing),
            OutputBuffer::I16(samples) => self.fill(samples, timing),
            OutputBuffer::I32(samples) => self.fill(samples, timing),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    /// Frames in one fade at the test rate.
    const RAMP_FRAMES: usize = 240;
    const REFILL_FRAMES: usize = 960;

    struct Rig {
        callback: DeviceCallback,
        rendered: rtrb::Producer<f32>,
        events: rtrb::Consumer<OutputEvent>,
        controls: Arc<OutputControls>,
    }

    fn rig(channels: u16) -> Rig {
        let (rendered, consumer) = rtrb::RingBuffer::new(1 << 20);
        let (producer, events) = rtrb::RingBuffer::new(16);
        let controls = Arc::new(OutputControls::new(1.0));
        Rig {
            callback: DeviceCallback::new(
                consumer,
                producer,
                Arc::clone(&controls),
                RATE,
                channels,
            ),
            rendered,
            events,
            controls,
        }
    }

    impl Rig {
        fn push(&mut self, samples: &[f32]) {
            for sample in samples {
                self.rendered.push(*sample).unwrap();
            }
        }

        fn render_f32(&mut self, samples: usize) -> Vec<f32> {
            let mut out = vec![9.0; samples];
            self.callback
                .render(OutputBuffer::F32(&mut out), CallbackTiming::now());
            out
        }

        fn render_i16(&mut self, samples: usize) -> Vec<i16> {
            let mut out = vec![99; samples];
            self.callback
                .render(OutputBuffer::I16(&mut out), CallbackTiming::now());
            out
        }

        fn events(&mut self) -> Vec<OutputEvent> {
            std::iter::from_fn(|| self.events.pop().ok()).collect()
        }
    }

    /// Plenty of audio at a constant level.
    fn level(value: f32, frames: usize) -> Vec<f32> {
        vec![value; frames]
    }

    // nornheim: SOFT-12/AC12
    #[test]
    fn device_buffer_receives_the_rendered_samples_in_order() {
        let mut rig = rig(1);
        let audio: Vec<f32> = (0..2000).map(|index| index as f32 / 4000.0).collect();
        rig.push(&audio);

        assert_eq!(rig.render_f32(500), audio[..500]);
    }

    // nornheim: SOFT-12/AC12
    #[test]
    fn second_buffer_continues_where_the_first_ended() {
        let mut rig = rig(2);
        let audio: Vec<f32> = (0..4000).map(|index| index as f32 / 8000.0).collect();
        rig.push(&audio);
        rig.render_f32(600);

        assert_eq!(rig.render_f32(600), audio[600..1200]);
    }

    // nornheim: SOFT-12
    #[test]
    fn frames_played_counts_the_frames_the_device_took() {
        let mut rig = rig(2);
        rig.push(&level(0.5, 4000));
        rig.render_f32(600);
        rig.render_f32(600);

        assert_eq!(rig.controls.frames_played(), 600);
    }

    // nornheim: SOFT-12/AC9
    #[test]
    fn volume_set_before_a_buffer_is_reached_within_one_ramp_of_that_buffer() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 4000));
        rig.render_f32(500);
        rig.controls.set_volume(0.5);

        let out = rig.render_f32(500);

        assert_eq!(out[RAMP_FRAMES - 1..], level(0.4, 500 - RAMP_FRAMES + 1));
    }

    // nornheim: SOFT-12/AC9
    #[test]
    fn volume_change_starts_from_the_level_the_previous_buffer_ended_at() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 4000));
        rig.render_f32(500);
        rig.controls.set_volume(0.0);

        let out = rig.render_f32(500);

        // The first frame of the ramp is one step below the old level.
        assert_eq!(out[0], 0.8 * (1.0 - 1.0 / RAMP_FRAMES as f32));
    }

    // nornheim: SOFT-12/AC9
    #[test]
    fn mute_brings_the_output_to_silence_within_one_ramp() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 4000));
        rig.render_f32(500);
        rig.controls.set_muted(true);

        let out = rig.render_f32(500);

        assert_eq!(out[RAMP_FRAMES - 1..], level(0.0, 500 - RAMP_FRAMES + 1));
    }

    // nornheim: SOFT-12/AC9
    #[test]
    fn track_gain_multiplies_with_the_volume() {
        let mut rig = rig(1);
        rig.controls.set_volume(0.5);
        rig.controls.set_track_gain(0.5);
        rig.push(&level(0.8, 4000));
        rig.render_f32(500);

        assert_eq!(rig.render_f32(100), level(0.2, 100));
    }

    // nornheim: SOFT-12/AC12
    #[test]
    fn full_scale_converts_to_the_largest_16_bit_value() {
        let mut rig = rig(1);
        rig.push(&level(1.0, 4000));

        // Dither moves a value by at most one step either way, and the top of
        // the range is clamped.
        let out = rig.render_i16(100);

        assert!(out.iter().all(|sample| *sample >= i16::MAX - 1));
    }

    // nornheim: SOFT-12/AC13
    #[test]
    fn level_between_two_16_bit_steps_is_preserved_in_the_average() {
        let mut rig = rig(1);
        let quarter_step = 0.25 / f32::from(i16::MAX);
        rig.push(&level(quarter_step, 200_000));

        let out = rig.render_i16(190_000);

        let mean = out.iter().map(|sample| f64::from(*sample)).sum::<f64>() / out.len() as f64;
        assert!((mean - 0.25).abs() < 0.01, "mean was {mean}");
    }

    // nornheim: SOFT-12/AC13
    #[test]
    fn rounding_error_of_16_bit_output_is_uncorrelated_from_sample_to_sample() {
        let mut rig = rig(1);
        let quarter_step = 0.25 / f32::from(i16::MAX);
        rig.push(&level(quarter_step, 200_000));

        let out = rig.render_i16(190_000);

        let error: Vec<f64> = out.iter().map(|sample| f64::from(*sample) - 0.25).collect();
        let variance = error.iter().map(|e| e * e).sum::<f64>();
        let lag_one = error.windows(2).map(|pair| pair[0] * pair[1]).sum::<f64>();
        let correlation = lag_one / variance;
        assert!(correlation.abs() < 0.02, "correlation was {correlation}");
    }

    // nornheim: SOFT-12/AC12
    #[test]
    fn full_scale_converts_to_the_largest_32_bit_value() {
        let mut rig = rig(1);
        rig.push(&level(1.0, 4000));
        let mut out = vec![0i32; 100];

        rig.callback
            .render(OutputBuffer::I32(&mut out), CallbackTiming::now());

        assert_eq!(out, vec![i32::MAX; 100]);
    }

    // nornheim: SOFT-12/AC11
    #[test]
    fn buffer_running_dry_ends_the_output_in_a_fade_to_silence() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 300));

        let out = rig.render_f32(500);

        // 300 frames were there: the last of them is silent, the one a full
        // ramp before it is at full level, and nothing follows.
        assert_eq!(
            (out[299 - RAMP_FRAMES], out[299], &out[300..]),
            (0.8, 0.0, &level(0.0, 200)[..])
        );
    }

    // nornheim: SOFT-12/AC11
    #[test]
    fn buffer_running_dry_is_reported_as_an_underrun_with_the_frames_played() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 300));

        rig.render_f32(500);

        assert_eq!(rig.events(), [OutputEvent::Underrun { frames_played: 300 }]);
    }

    // nornheim: SOFT-12/AC11
    #[test]
    fn output_stays_silent_until_the_refill_amount_has_arrived() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 300));
        rig.render_f32(500);
        rig.push(&level(0.8, REFILL_FRAMES - 100));

        assert_eq!(rig.render_f32(200), level(0.0, 200));
    }

    // nornheim: SOFT-12/AC11
    #[test]
    fn output_resumes_with_a_fade_in_once_the_refill_amount_has_arrived() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 300));
        rig.render_f32(500);
        rig.push(&level(0.8, REFILL_FRAMES + 2000));

        let out = rig.render_f32(500);

        // The first frame is one ramp step up from silence, the last frame of
        // the ramp is at full level.
        assert_eq!(
            (out[0], out[RAMP_FRAMES - 1]),
            (0.8 * (1.0 / RAMP_FRAMES as f32), 0.8)
        );
    }

    // nornheim: SOFT-12/AC11
    #[test]
    fn resuming_after_an_underrun_is_reported_as_recovered() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 300));
        rig.render_f32(500);
        rig.events();
        rig.push(&level(0.8, REFILL_FRAMES + 2000));

        rig.render_f32(500);

        assert_eq!(
            rig.events(),
            [OutputEvent::Recovered { frames_played: 300 }]
        );
    }

    // nornheim: SOFT-12
    #[test]
    fn buffer_emptying_when_no_audio_is_expected_plays_out_at_full_level() {
        let mut rig = rig(1);
        rig.controls.set_expecting_audio(false);
        rig.push(&level(0.8, 300));

        let out = rig.render_f32(500);

        assert_eq!(out, [level(0.8, 300), level(0.0, 200)].concat());
    }

    // nornheim: SOFT-12
    #[test]
    fn buffer_emptying_when_no_audio_is_expected_reports_nothing() {
        let mut rig = rig(1);
        rig.controls.set_expecting_audio(false);
        rig.push(&level(0.8, 300));

        rig.render_f32(500);

        assert_eq!(rig.events(), []);
    }

    // nornheim: SOFT-16/AC9
    #[test]
    fn pausing_fades_the_output_to_silence_within_one_ramp() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 4000));
        rig.render_f32(500);
        rig.controls.set_paused(true);

        let out = rig.render_f32(500);

        assert_eq!(
            (out[0], &out[RAMP_FRAMES - 1..]),
            (
                0.8 * ((RAMP_FRAMES - 1) as f32 / RAMP_FRAMES as f32),
                &level(0.0, 500 - RAMP_FRAMES + 1)[..]
            )
        );
    }

    // nornheim: SOFT-16/AC9
    #[test]
    fn paused_output_takes_no_more_audio_than_its_fade() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 4000));
        rig.render_f32(500);
        rig.controls.set_paused(true);
        rig.render_f32(500);
        rig.render_f32(500);

        assert_eq!(rig.controls.frames_consumed(), (500 + RAMP_FRAMES) as u64);
    }

    // nornheim: SOFT-16/AC9
    #[test]
    fn resuming_continues_with_the_audio_that_followed_the_pause_point() {
        let mut rig = rig(1);
        let audio: Vec<f32> = (0..4000).map(|index| index as f32 / 4000.0).collect();
        rig.push(&audio);
        rig.render_f32(500);
        rig.controls.set_paused(true);
        rig.render_f32(500);
        rig.controls.set_paused(false);

        let out = rig.render_f32(500);

        // After the fade-in, the samples are those directly after the last
        // one the fade-out took.
        let resumed_at = 500 + RAMP_FRAMES;
        assert_eq!(
            out[RAMP_FRAMES - 1..],
            audio[resumed_at + RAMP_FRAMES - 1..resumed_at + 500]
        );
    }

    // nornheim: SOFT-16/AC9
    #[test]
    fn resuming_fades_the_output_in() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 4000));
        rig.render_f32(500);
        rig.controls.set_paused(true);
        rig.render_f32(500);
        rig.controls.set_paused(false);

        let out = rig.render_f32(500);

        assert_eq!(out[0], 0.8 * (1.0 / RAMP_FRAMES as f32));
    }

    // nornheim: SOFT-16/AC10
    #[test]
    fn flush_makes_the_output_resume_with_the_audio_from_the_flush_point() {
        let mut rig = rig(1);
        let audio: Vec<f32> = (0..6000).map(|index| index as f32 / 8000.0).collect();
        rig.push(&audio);
        rig.render_f32(500);
        rig.controls.flush_to(3000);
        rig.render_f32(500);

        let out = rig.render_f32(500);

        assert_eq!(out[RAMP_FRAMES - 1..], audio[3000 + RAMP_FRAMES - 1..3500]);
    }

    // nornheim: SOFT-16/AC10
    #[test]
    fn flush_fades_out_what_was_playing() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 6000));
        rig.render_f32(500);
        rig.controls.flush_to(3000);

        let out = rig.render_f32(500);

        assert_eq!(
            (out[0], &out[RAMP_FRAMES - 1..]),
            (
                0.8 * ((RAMP_FRAMES - 1) as f32 / RAMP_FRAMES as f32),
                &level(0.0, 500 - RAMP_FRAMES + 1)[..]
            )
        );
    }

    // nornheim: SOFT-16/AC10
    #[test]
    fn frames_consumed_after_a_flush_is_the_flush_point() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 6000));
        rig.render_f32(500);
        rig.controls.flush_to(3000);

        rig.render_f32(500);

        assert_eq!(rig.controls.frames_consumed(), 3000);
    }

    // nornheim: SOFT-16/AC12
    #[test]
    fn frames_played_leaves_out_the_frames_a_flush_threw_away() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 6000));
        rig.render_f32(500);
        rig.controls.flush_to(3000);

        rig.render_f32(500);

        assert_eq!(rig.controls.frames_played(), (500 + RAMP_FRAMES) as u64);
    }

    // nornheim: SOFT-16/AC10
    #[test]
    fn waiting_for_audio_after_a_flush_is_silence_and_is_reported_as_nothing() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 1000));
        rig.render_f32(500);
        rig.controls.flush_to(1000);
        rig.render_f32(500);

        let out = rig.render_f32(500);

        assert_eq!((out, rig.events()), (level(0.0, 500), Vec::new()));
    }

    // nornheim: SOFT-16/AC10, SOFT-16/AC11
    #[test]
    fn audio_arriving_after_a_flush_is_faded_in_without_waiting_for_the_refill_amount() {
        let mut rig = rig(1);
        rig.push(&level(0.8, 1000));
        rig.render_f32(500);
        rig.controls.flush_to(1000);
        rig.render_f32(500);
        // Less than the refill amount, but enough for a buffer and a fade.
        rig.push(&level(0.8, 500 + RAMP_FRAMES));

        let out = rig.render_f32(500);

        assert_eq!(out[RAMP_FRAMES - 1], 0.8);
    }

    /// A rig whose callback copies what it plays into a tap.
    fn tapped_rig() -> (Rig, crate::tap::TapReader) {
        let (rendered, consumer) = rtrb::RingBuffer::new(1 << 20);
        let (producer, events) = rtrb::RingBuffer::new(16);
        let controls = Arc::new(OutputControls::new(1.0));
        let (writer, reader) = crate::tap::tap(RATE, 1, Duration::from_secs(1));
        let callback = DeviceCallback::new(consumer, producer, Arc::clone(&controls), RATE, 1)
            .with_tap(writer);
        (
            Rig {
                callback,
                rendered,
                events,
                controls,
            },
            reader,
        )
    }

    // nornheim: SOFT-18/AC1
    #[test]
    fn tap_receives_the_audio_as_it_was_before_the_volume() {
        let (mut rig, tap) = tapped_rig();
        rig.controls.set_volume(0.5);
        rig.push(&level(0.8, 4000));

        rig.render_f32(500);

        assert_eq!(tap.read_latest(500).unwrap().samples, level(0.8, 500));
    }

    // nornheim: SOFT-18/AC1
    #[test]
    fn tap_receives_silence_for_the_part_of_a_buffer_that_had_no_audio() {
        let (mut rig, tap) = tapped_rig();
        rig.controls.set_expecting_audio(false);
        rig.push(&level(0.8, 300));

        rig.render_f32(500);

        assert_eq!(
            tap.read_latest(500).unwrap().samples,
            [level(0.8, 300), level(0.0, 200)].concat()
        );
    }

    // nornheim: SOFT-18/AC1
    #[test]
    fn tap_follows_the_fade_of_a_pause() {
        let (mut rig, tap) = tapped_rig();
        rig.push(&level(0.8, 4000));
        rig.controls.set_paused(true);

        rig.render_f32(500);

        let tapped = tap.read_latest(500).unwrap().samples;
        assert_eq!(
            (tapped[0], &tapped[RAMP_FRAMES - 1..]),
            (
                0.8 * ((RAMP_FRAMES - 1) as f32 / RAMP_FRAMES as f32),
                &level(0.0, 500 - RAMP_FRAMES + 1)[..]
            )
        );
    }

    // nornheim: SOFT-18/AC1
    #[test]
    fn first_frame_of_a_buffer_is_marked_as_heard_when_the_device_says_it_will_be() {
        let (mut rig, tap) = tapped_rig();
        rig.push(&level(0.8, 4000));
        rig.render_f32(500);
        let timing = CallbackTiming {
            at: std::time::Instant::now(),
            until_heard: Some(Duration::from_millis(20)),
        };
        let mut out = vec![0.0; 500];

        rig.callback.render(OutputBuffer::F32(&mut out), timing);

        // The second buffer starts at frame 500.
        assert_eq!(tap.frame_heard_at(timing.heard_at()), 500);
    }

    // nornheim: SOFT-12/AC6
    #[test]
    fn rendered_buffer_at_the_default_length_holds_150_ms() {
        assert_eq!(rendered_buffer_frames(48_000, DEFAULT_BUFFER), 7200);
    }

    // nornheim: SOFT-12/AC6
    #[test]
    fn rendered_buffer_shorter_than_the_minimum_is_the_minimum() {
        assert_eq!(
            rendered_buffer_frames(48_000, Duration::from_millis(1)),
            2400
        );
    }

    // nornheim: SOFT-12/AC6
    #[test]
    fn rendered_buffer_longer_than_the_maximum_is_the_maximum() {
        assert_eq!(
            rendered_buffer_frames(48_000, Duration::from_secs(10)),
            24_000
        );
    }
}
