//! The analysis tap: a copy of the audio being played, for visualizers.
//!
//! The device callback writes every frame it is about to hand to the device
//! into the tap, together with the time at which it will be heard. The
//! Visualization Host reads the frames that are being heard at the moment a
//! picture is shown, so that what is seen matches what is heard.
//!
//! The tap is taken after the DSP chain and before the listener's volume:
//! visuals show what the chain produced, and do not shrink when the volume is
//! turned down.
//!
//! The writer never waits and never looks at the reader. The tap is a ring of
//! atomics that the writer goes round and round, overwriting the oldest
//! audio. A reader copies the frames it wants and then checks that the writer
//! did not come round and overwrite them while it was copying; if it did, the
//! reader takes the frames again.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How many times a reader takes its frames again before it gives up on a
/// read. Being overtaken even once needs the reader to stall for the whole
/// length of the tap.
const READ_ATTEMPTS: usize = 4;

struct Shared {
    sample_rate: u32,
    channels: usize,
    /// Frames the ring holds.
    capacity: usize,
    /// Samples, as the bits of `f32`s: the channels of each frame next to
    /// each other, frame `n` at index `n % capacity`.
    samples: Vec<AtomicU32>,
    /// Frames whose writing has completed since the tap was made.
    written: AtomicU64,
    /// Frames whose writing has started, including one still in progress.
    started: AtomicU64,
    /// When the frame at `anchor_frame` is heard, in nanoseconds since
    /// `epoch`, with a counter that is odd while the pair is being changed.
    anchor_sequence: AtomicU64,
    anchor_frame: AtomicU64,
    anchor_nanos: AtomicU64,
    epoch: Instant,
}

/// The writing end, owned by the device callback.
pub struct TapWriter {
    shared: Arc<Shared>,
    written: u64,
}

/// A reading end. It can be cloned and used from any thread.
#[derive(Clone)]
pub struct TapReader {
    shared: Arc<Shared>,
}

/// Makes a tap that holds the last `length` of audio.
pub fn tap(sample_rate: u32, channels: u16, length: Duration) -> (TapWriter, TapReader) {
    let channels = usize::from(channels.max(1));
    let capacity = ((u128::from(sample_rate) * length.as_micros() / 1_000_000) as usize).max(1);
    let shared = Arc::new(Shared {
        sample_rate,
        channels,
        capacity,
        samples: (0..capacity * channels)
            .map(|_| AtomicU32::new(0))
            .collect(),
        written: AtomicU64::new(0),
        started: AtomicU64::new(0),
        anchor_sequence: AtomicU64::new(0),
        anchor_frame: AtomicU64::new(0),
        anchor_nanos: AtomicU64::new(0),
        epoch: Instant::now(),
    });
    (
        TapWriter {
            shared: Arc::clone(&shared),
            written: 0,
        },
        TapReader { shared },
    )
}

impl TapWriter {
    /// Marks the next frame to be written as the one heard at `heard_at`.
    /// Called once per device buffer, before its frames are written.
    pub fn mark(&mut self, heard_at: Instant) {
        let shared = &self.shared;
        let nanos = heard_at.saturating_duration_since(shared.epoch).as_nanos() as u64;
        // Odd while the pair changes, so that a reader does not combine the
        // frame of one mark with the time of another.
        shared.anchor_sequence.fetch_add(1, Ordering::AcqRel);
        shared.anchor_frame.store(self.written, Ordering::Release);
        shared.anchor_nanos.store(nanos, Ordering::Release);
        shared.anchor_sequence.fetch_add(1, Ordering::AcqRel);
    }

    /// Writes one sample. Samples are written frame by frame, starting with
    /// channel 0 and taking the channels one after the other;
    /// [`TapWriter::end_frame`] follows each frame.
    pub fn sample(&mut self, channel: usize, value: f32) {
        let shared = &self.shared;
        if channel == 0 {
            // A reader must see that this slot is being overwritten before it
            // can see the first new sample, not only when the frame completes.
            shared.started.store(self.written + 1, Ordering::Release);
        }
        let index = (self.written % shared.capacity as u64) as usize * shared.channels + channel;
        shared.samples[index].store(value.to_bits(), Ordering::Relaxed);
    }

    /// Completes the frame whose samples have just been written.
    pub fn end_frame(&mut self) {
        self.written += 1;
        self.shared.written.store(self.written, Ordering::Release);
    }

    /// Writes whole frames, the channels of each frame next to each other.
    pub fn write(&mut self, frames: &[f32]) {
        let channels = self.shared.channels;
        for frame in frames.chunks_exact(channels) {
            for (channel, value) in frame.iter().enumerate() {
                self.sample(channel, *value);
            }
            self.end_frame();
        }
    }

    /// Frames written since the tap was made.
    pub fn frames_written(&self) -> u64 {
        self.written
    }
}

/// Frames read from the tap.
#[derive(Debug, Clone, PartialEq)]
pub struct TapSlice {
    /// The position in the stream of the first frame read.
    pub first_frame: u64,
    /// The frames, the channels of each frame next to each other.
    pub samples: Vec<f32>,
}

impl TapReader {
    pub fn sample_rate(&self) -> u32 {
        self.shared.sample_rate
    }

    pub fn channels(&self) -> usize {
        self.shared.channels
    }

    /// Frames written since the tap was made.
    pub fn frames_written(&self) -> u64 {
        self.shared.written.load(Ordering::Acquire)
    }

    /// Frames whose writing has started, including one still in progress.
    fn frames_started(&self) -> u64 {
        self.shared.started.load(Ordering::Acquire)
    }

    /// The mark as the writer last set it: a frame and when it is heard.
    fn anchor(&self) -> (u64, u64) {
        let shared = &self.shared;
        loop {
            let before = shared.anchor_sequence.load(Ordering::Acquire);
            let frame = shared.anchor_frame.load(Ordering::Acquire);
            let nanos = shared.anchor_nanos.load(Ordering::Acquire);
            let after = shared.anchor_sequence.load(Ordering::Acquire);
            if before == after && before.is_multiple_of(2) {
                return (frame, nanos);
            }
            std::hint::spin_loop();
        }
    }

    /// The position in the stream of the frame that is heard at `moment`.
    pub fn frame_heard_at(&self, moment: Instant) -> u64 {
        let (frame, nanos) = self.anchor();
        let moment = moment
            .saturating_duration_since(self.shared.epoch)
            .as_nanos() as i128;
        let offset =
            (moment - i128::from(nanos)) * i128::from(self.shared.sample_rate) / 1_000_000_000;
        (i128::from(frame) + offset).max(0) as u64
    }

    /// Reads the `frames` frames that end with frame `end` (exclusive). An
    /// end beyond what has been written means the latest frames. Returns
    /// `None` when those frames are no longer in the tap, when fewer than
    /// `frames` have been written, or when more are asked for than the tap
    /// holds.
    pub fn read_ending_at(&self, end: u64, frames: usize) -> Option<TapSlice> {
        let shared = &self.shared;
        if frames > shared.capacity {
            return None;
        }
        for _ in 0..READ_ATTEMPTS {
            let written = self.frames_written();
            let started = self.frames_started();
            let end = end.min(written);
            let first_frame = end.checked_sub(frames as u64)?;
            // Frames this old have been overwritten, including a frame whose
            // overwrite has started but not completed.
            if started - first_frame > shared.capacity as u64 {
                return None;
            }

            let mut samples = Vec::with_capacity(frames * shared.channels);
            for frame in first_frame..end {
                let index = (frame % shared.capacity as u64) as usize * shared.channels;
                for channel in 0..shared.channels {
                    samples.push(f32::from_bits(
                        shared.samples[index + channel].load(Ordering::Relaxed),
                    ));
                }
            }

            // The copy is good if the writer has not started coming round to
            // the first frame copied.
            if self.frames_started() - first_frame <= shared.capacity as u64 {
                return Some(TapSlice {
                    first_frame,
                    samples,
                });
            }
        }
        None
    }

    /// Reads the `frames` frames that end with the one heard at `moment`. A
    /// moment later than everything written means the latest frames.
    pub fn read_heard_at(&self, moment: Instant, frames: usize) -> Option<TapSlice> {
        self.read_ending_at(self.frame_heard_at(moment), frames)
    }

    /// Reads the latest `frames` frames written.
    pub fn read_latest(&self, frames: usize) -> Option<TapSlice> {
        self.read_ending_at(u64::MAX, frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// A mono tap of a tenth of a second: 4800 frames.
    fn mono() -> (TapWriter, TapReader) {
        tap(RATE, 1, Duration::from_millis(100))
    }

    /// Frames that count up from `from`.
    fn counting(from: u64, frames: usize) -> Vec<f32> {
        (from..from + frames as u64)
            .map(|frame| frame as f32)
            .collect()
    }

    // nornheim: SOFT-18
    #[test]
    fn latest_frames_are_the_ones_written_last() {
        let (mut writer, reader) = mono();
        writer.write(&counting(0, 1000));

        assert_eq!(
            reader.read_latest(100),
            Some(TapSlice {
                first_frame: 900,
                samples: counting(900, 100),
            })
        );
    }

    // nornheim: SOFT-18
    #[test]
    fn frames_of_a_stereo_tap_keep_their_channels_next_to_each_other() {
        let (mut writer, reader) = tap(RATE, 2, Duration::from_millis(100));
        writer.write(&[0.1, -0.1, 0.2, -0.2, 0.3, -0.3]);

        assert_eq!(
            reader.read_latest(2).unwrap().samples,
            [0.2, -0.2, 0.3, -0.3]
        );
    }

    // nornheim: SOFT-18/AC4
    #[test]
    fn reader_that_fell_behind_gets_the_most_recent_audio() {
        let (mut writer, reader) = mono();
        // Three times round the tap without a read.
        writer.write(&counting(0, 14_400));

        assert_eq!(
            reader.read_latest(4800).unwrap().samples,
            counting(9600, 4800)
        );
    }

    // nornheim: SOFT-18/AC4
    #[test]
    fn frames_that_have_been_overwritten_cannot_be_read() {
        let (mut writer, reader) = mono();
        writer.write(&counting(0, 14_400));

        assert_eq!(reader.read_ending_at(5000, 100), None);
    }

    // nornheim: SOFT-18
    #[test]
    fn more_frames_than_have_been_written_cannot_be_read() {
        let (mut writer, reader) = mono();
        writer.write(&counting(0, 50));

        assert_eq!(reader.read_latest(100), None);
    }

    // nornheim: SOFT-18
    #[test]
    fn more_frames_than_the_tap_holds_cannot_be_read() {
        let (mut writer, reader) = mono();
        writer.write(&counting(0, 14_400));

        assert_eq!(reader.read_latest(4801), None);
    }

    // nornheim: SOFT-18/AC6
    #[test]
    fn frame_heard_at_the_marked_moment_is_the_marked_frame() {
        let (mut writer, reader) = mono();
        writer.write(&counting(0, 480));
        let heard_at = Instant::now() + Duration::from_millis(30);

        writer.mark(heard_at);

        assert_eq!(reader.frame_heard_at(heard_at), 480);
    }

    // nornheim: SOFT-18/AC6
    #[test]
    fn frame_heard_some_time_after_the_mark_is_that_much_further_on_at_the_sample_rate() {
        let (mut writer, reader) = mono();
        let heard_at = Instant::now();
        writer.mark(heard_at);

        // Five milliseconds at 48 kHz are 240 frames.
        assert_eq!(
            reader.frame_heard_at(heard_at + Duration::from_millis(5)),
            240
        );
    }

    // nornheim: SOFT-18/AC6
    #[test]
    fn read_for_a_moment_returns_the_frames_that_end_with_the_one_heard_then() {
        let (mut writer, reader) = mono();
        let first_block_heard_at = Instant::now();
        writer.mark(first_block_heard_at);
        writer.write(&counting(0, 480));
        writer.mark(first_block_heard_at + Duration::from_millis(10));
        writer.write(&counting(480, 480));

        let slice = reader.read_heard_at(first_block_heard_at + Duration::from_millis(15), 240);

        // Fifteen milliseconds in, frame 720 is being heard.
        assert_eq!(
            slice,
            Some(TapSlice {
                first_frame: 480,
                samples: counting(480, 240),
            })
        );
    }

    // nornheim: SOFT-18/AC6
    #[test]
    fn read_for_a_moment_later_than_everything_written_returns_the_latest_frames() {
        let (mut writer, reader) = mono();
        let heard_at = Instant::now();
        writer.mark(heard_at);
        writer.write(&counting(0, 480));

        let slice = reader.read_heard_at(heard_at + Duration::from_secs(5), 100);

        assert_eq!(slice.unwrap().first_frame, 380);
    }

    // nornheim: SOFT-18
    #[test]
    fn writer_counts_the_frames_it_wrote_whether_or_not_anything_reads() {
        let (mut writer, reader) = mono();
        drop(reader);

        writer.write(&counting(0, 14_400));

        assert_eq!(writer.frames_written(), 14_400);
    }

    // nornheim: SOFT-155, SOFT-18/AC4
    #[test]
    fn frame_whose_overwrite_has_started_is_not_returned_as_readable() {
        let (mut writer, reader) = mono();
        writer.write(&counting(0, 4_800));

        // Slot zero is being overwritten, but the frame is not complete yet.
        writer.sample(0, 99.0);

        assert!(reader.read_ending_at(4_800, 4_800).is_none());
    }

    // nornheim: SOFT-18
    #[test]
    fn slice_read_while_the_writer_runs_holds_consecutive_frames() {
        let (mut writer, reader) = mono();
        let writing = std::thread::spawn(move || {
            for block in 0..4000u64 {
                writer.write(&counting(block * 480, 480));
            }
        });

        let mut torn = 0;
        while !writing.is_finished() {
            if let Some(slice) = reader.read_latest(2400) {
                let consecutive =
                    slice.samples.iter().enumerate().all(|(offset, sample)| {
                        *sample == (slice.first_frame + offset as u64) as f32
                    });
                torn += usize::from(!consecutive);
            }
        }
        writing.join().unwrap();

        assert_eq!(torn, 0);
    }
}
