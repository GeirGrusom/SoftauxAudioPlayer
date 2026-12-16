//! How loud audio is, as one number for a track: integrated loudness by
//! ITU-R BS.1770, in LUFS, with the gating of EBU R128. It is what volume
//! normalization rests on, and what ReplayGain tags of the second version
//! hold.
//!
//! The audio is passed through two filters that make the measure follow the
//! ear, and its power is taken in blocks of 0.4 seconds, each beginning a
//! tenth of a second after the one before. Blocks quieter than −70 LUFS are
//! left out, and then those more than 10 LU quieter than the mean of the
//! rest, so that a pause or a long fade does not make a loud track count as
//! a quiet one. The mean power of the blocks that are left is the loudness.
//!
//! Plain arithmetic: nothing here knows of files, decoders or the rest of
//! the player.

mod counts;
mod filter;

pub use counts::{BINS, Counts, Malformed};

use filter::Filter;

/// The version of the method. What was measured by another version is
/// measured again.
pub const METHOD: u32 = 1;

/// Blocks at or below this loudness, in LUFS, are part of no loudness.
const ABSOLUTE_GATE: f64 = -70.0;
/// What the standard adds so that a full-scale sine of 1 kHz in both of two
/// channels is 0 LUFS, the filters' gain at that pitch being what it is.
const OFFSET: f64 = -0.691;
/// A block is this many parts of a tenth of a second.
const PARTS: usize = 4;

/// The loudness, in LUFS, of audio whose weighted power is this.
fn loudness_of(power: f64) -> f64 {
    OFFSET + 10.0 * power.log10()
}

/// The weighted power of audio that is this loud, in LUFS.
fn power_of(loudness: f64) -> f64 {
    10_f64.powf((loudness - OFFSET) / 10.0)
}

/// How much each channel's power counts for, with the channels in the
/// conventional WAV order, which is the order decoders give them in.
///
/// The standard counts the front channels once, the surround channels at
/// the listener's sides 1.41 times (sound from there is heard as louder),
/// and the low-frequency channel not at all.
///
/// A file of one channel is played out of both speakers, where it is as
/// loud as the same signal in two channels. So it counts twice. By the
/// standard alone, every mono track would measure 3 LU below a stereo track
/// that sounds as loud, and be played that much too loud.
fn weights(channels: usize) -> Vec<f64> {
    const SIDE: f64 = 1.41;
    match channels {
        1 => vec![2.0],
        // Quadraphonic: left, right and the two behind.
        4 => vec![1.0, 1.0, SIDE, SIDE],
        // Left, right, centre and the two surrounds.
        5 => vec![1.0, 1.0, 1.0, SIDE, SIDE],
        // 5.1: the fourth is the low-frequency channel.
        6 => vec![1.0, 1.0, 1.0, 0.0, SIDE, SIDE],
        // 6.1: a centre behind, then the two at the sides.
        7 => vec![1.0, 1.0, 1.0, 0.0, 1.0, SIDE, SIDE],
        // 7.1: the two behind, then the two at the sides.
        8 => vec![1.0, 1.0, 1.0, 0.0, 1.0, 1.0, SIDE, SIDE],
        other => vec![1.0; other],
    }
}

/// What was measured of a piece of audio.
#[derive(Debug, Clone, PartialEq)]
pub struct Measurement {
    /// The integrated loudness in LUFS, or `None` for audio that has none:
    /// it is silent throughout, or shorter than one block.
    pub loudness: Option<f64>,
    /// The largest sample, as a part of full scale.
    pub peak: f32,
    /// The blocks by loudness, for working out an album's loudness.
    pub counts: Counts,
}

/// What an album's tracks together amount to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Album {
    /// The loudness of the album as one piece of audio, in LUFS, or `None`
    /// when no track of it has any.
    pub loudness: Option<f64>,
    /// The largest of the tracks' peaks.
    pub peak: f32,
}

/// An album's loudness and peak, from the counts and the peak of each of
/// its tracks.
pub fn album<'a>(tracks: impl IntoIterator<Item = (&'a Counts, f32)>) -> Album {
    let mut together = Counts::default();
    let mut peak = 0.0_f32;
    for (counts, track_peak) in tracks {
        together.add(counts);
        peak = peak.max(track_peak);
    }
    Album {
        loudness: together.loudness(),
        peak,
    }
}

/// One channel as it is measured.
struct Channel {
    weight: f64,
    shelf: Filter,
    high_pass: Filter,
    /// The filtered samples of the part being gathered, squared and
    /// summed.
    gathered: f64,
}

/// Measures audio that is given to it piece by piece.
pub struct Meter {
    rate: u64,
    channels: Vec<Channel>,
    /// Frames taken so far.
    frames: u64,
    /// Parts finished so far, each a tenth of a second.
    parts_done: u64,
    /// Where the part being gathered began.
    part_began: u64,
    /// The weighted sum of squares and the frames of the last parts
    /// finished, the newest last: three at most, which with the next one
    /// make a block.
    parts: Vec<(f64, u64)>,
    /// The power of every block.
    blocks: Vec<f64>,
    peak: f32,
}

impl Meter {
    /// A meter for audio at `rate` with `channels` channels in the
    /// conventional WAV order.
    pub fn new(rate: u32, channels: usize) -> Self {
        let rate = rate.max(1);
        Self {
            rate: u64::from(rate),
            channels: weights(channels.max(1))
                .into_iter()
                .map(|weight| Channel {
                    weight,
                    shelf: Filter::new(filter::shelf(rate)),
                    high_pass: Filter::new(filter::high_pass(rate)),
                    gathered: 0.0,
                })
                .collect(),
            frames: 0,
            parts_done: 0,
            part_began: 0,
            parts: Vec::with_capacity(PARTS),
            blocks: Vec::new(),
            peak: 0.0,
        }
    }

    /// The frame at which the part being gathered ends. Parts are a tenth
    /// of a second, to the nearest frame below where the rate is not a
    /// multiple of ten.
    fn part_ends(&self) -> u64 {
        ((self.parts_done + 1) * self.rate / 10).max(self.part_began + 1)
    }

    /// Takes the next audio: one channel's samples after another's, as a
    /// decoder gives them. The pieces may be of any size; what is measured
    /// does not depend on where they are cut.
    pub fn push(&mut self, block: &[f32]) {
        let frames = block.len() / self.channels.len();
        let mut taken = 0;
        while taken < frames {
            let wanted = (self.part_ends() - self.frames).min((frames - taken) as u64) as usize;
            for (index, channel) in self.channels.iter_mut().enumerate() {
                let samples = &block[index * frames + taken..][..wanted];
                for sample in samples {
                    self.peak = self.peak.max(sample.abs());
                }
                // The low-frequency channel counts for nothing.
                if channel.weight > 0.0 {
                    for sample in samples {
                        let filtered = channel
                            .high_pass
                            .next(channel.shelf.next(f64::from(*sample)));
                        channel.gathered += filtered * filtered;
                    }
                }
            }
            taken += wanted;
            self.frames += wanted as u64;
            if self.frames == self.part_ends() {
                self.end_part();
            }
        }
    }

    /// Ends the part being gathered, which with the three before it is a
    /// block.
    fn end_part(&mut self) {
        let gathered = self
            .channels
            .iter_mut()
            .map(|channel| channel.weight * std::mem::take(&mut channel.gathered))
            .sum();
        self.parts.push((gathered, self.frames - self.part_began));
        self.parts_done += 1;
        self.part_began = self.frames;
        if self.parts.len() == PARTS {
            let (squares, frames) = self.parts.iter().fold((0.0, 0), |(squares, frames), part| {
                (squares + part.0, frames + part.1)
            });
            self.blocks.push(squares / frames as f64);
            self.parts.remove(0);
        }
    }

    /// What all the audio taken amounts to. Audio after the last whole
    /// block's end, less than a tenth of a second, is part of the peak
    /// only.
    pub fn finish(self) -> Measurement {
        let mut counts = Counts::default();
        for power in &self.blocks {
            counts.count(*power);
        }
        Measurement {
            loudness: integrated(&self.blocks),
            peak: self.peak,
            counts,
        }
    }
}

/// The mean of these powers, or `None` when there are none.
fn mean(powers: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, count) = powers.fold((0.0, 0_u64), |(sum, count), power| (sum + power, count + 1));
    (count > 0).then(|| sum / count as f64)
}

/// The integrated loudness of blocks of these powers, by both gates.
fn integrated(blocks: &[f64]) -> Option<f64> {
    let quietest = power_of(ABSOLUTE_GATE);
    let heard = || blocks.iter().copied().filter(|power| *power > quietest);
    let gate = mean(heard())? * counts::RELATIVE_GATE;
    mean(heard().filter(|power| *power > gate)).map(loudness_of)
}
