//! A track's blocks counted by how loud they are, which is what is kept of
//! a track so that the loudness of an album can be worked out later.
//!
//! An album's loudness is that of the album as one piece of audio: all the
//! blocks of all its tracks, gated together. With each track's blocks
//! counted in steps of a tenth of a loudness unit, the counts of an
//! album's tracks are added and gated, and nothing is decoded again. The
//! answer is right to within a step.

use std::fmt;

use crate::{ABSOLUTE_GATE, loudness_of, power_of};

/// Steps to a loudness unit.
const STEPS: f64 = 10.0;
/// How many steps there are: from −70 LUFS, below which no block counts,
/// to +5 LUFS. A louder block, which only audio far over full scale gives,
/// is counted in the last step.
pub const BINS: usize = 750;

/// How many of a track's blocks, or an album's, fall at each loudness.
#[derive(Clone, PartialEq, Eq)]
pub struct Counts {
    bins: Vec<u32>,
}

impl fmt::Debug for Counts {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Counts({} blocks)", self.blocks())
    }
}

impl Default for Counts {
    fn default() -> Self {
        Self {
            bins: vec![0; BINS],
        }
    }
}

/// Why packed counts could not be unpacked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Malformed {
    /// The bytes end in the middle of a number or of a run of counts.
    CutShort,
    /// A number is larger than a count can be.
    NumberTooLarge,
    /// The counts go on past the loudest step there is.
    TooManySteps,
}

impl fmt::Display for Malformed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::CutShort => "the packed counts are cut short",
            Self::NumberTooLarge => "the packed counts hold a number too large for a count",
            Self::TooManySteps => "the packed counts go on past the loudest step",
        })
    }
}

impl std::error::Error for Malformed {}

impl Counts {
    /// Counts a block of this power. A block at or below the absolute gate
    /// is left out: it is never part of any loudness.
    pub(crate) fn count(&mut self, power: f64) {
        let loudness = loudness_of(power);
        if loudness > ABSOLUTE_GATE {
            let step = ((loudness - ABSOLUTE_GATE) * STEPS) as usize;
            let bin = &mut self.bins[step.min(BINS - 1)];
            *bin = bin.saturating_add(1);
        }
    }

    /// Adds another track's counts to these.
    pub fn add(&mut self, other: &Counts) {
        for (bin, more) in self.bins.iter_mut().zip(&other.bins) {
            *bin = bin.saturating_add(*more);
        }
    }

    /// How many blocks are counted.
    pub fn blocks(&self) -> u64 {
        self.bins.iter().map(|count| u64::from(*count)).sum()
    }

    /// The power a block in a step is taken to have: that of the middle of
    /// the step.
    fn power(step: usize) -> f64 {
        power_of(ABSOLUTE_GATE + (step as f64 + 0.5) / STEPS)
    }

    /// The mean power of the blocks from a step up, or `None` when there
    /// are none.
    fn mean_from(&self, first: usize) -> Option<f64> {
        let (power, blocks) = self.bins[first..]
            .iter()
            .enumerate()
            .filter(|(_, count)| **count > 0)
            .fold((0.0, 0_u64), |(power, blocks), (step, count)| {
                (
                    power + f64::from(*count) * Self::power(first + step),
                    blocks + u64::from(*count),
                )
            });
        (blocks > 0).then(|| power / blocks as f64)
    }

    /// The integrated loudness of the counted blocks, in LUFS, or `None`
    /// when no block is counted. The blocks more than 10 LU below the mean
    /// of them all are left out, as the gating says.
    pub fn loudness(&self) -> Option<f64> {
        let gate = self.mean_from(0)? * RELATIVE_GATE;
        let first = (0..BINS).find(|step| Self::power(*step) > gate)?;
        self.mean_from(first).map(loudness_of)
    }

    /// The counts in a few hundred bytes, for keeping.
    ///
    /// The steps are gone through from the quietest: how many are empty,
    /// how many after those are not, and the count of each of these; and
    /// so on to the last step that is not empty. Every number is written
    /// seven bits to a byte, the lowest first, with the top bit of a byte
    /// saying that more follow.
    pub fn pack(&self) -> Vec<u8> {
        let mut packed = Vec::new();
        let mut step = 0;
        while let Some(empty) = self.bins[step..].iter().position(|count| *count > 0) {
            let first = step + empty;
            let filled = self.bins[first..]
                .iter()
                .position(|count| *count == 0)
                .unwrap_or(BINS - first);
            write_number(&mut packed, empty as u32);
            write_number(&mut packed, filled as u32);
            for count in &self.bins[first..first + filled] {
                write_number(&mut packed, *count);
            }
            step = first + filled;
        }
        packed
    }

    /// The counts that [`Counts::pack`] packed.
    pub fn unpack(mut packed: &[u8]) -> Result<Self, Malformed> {
        let mut counts = Self::default();
        let mut step = 0_usize;
        while !packed.is_empty() {
            let empty = read_number(&mut packed)? as usize;
            let filled = read_number(&mut packed)? as usize;
            let first = step.saturating_add(empty);
            let end = first.saturating_add(filled);
            if end > BINS {
                return Err(Malformed::TooManySteps);
            }
            for bin in &mut counts.bins[first..end] {
                *bin = read_number(&mut packed)?;
            }
            step = end;
        }
        Ok(counts)
    }
}

/// A block is left out when its power is below this part of the mean of
/// the blocks above the absolute gate: 10 LU below it.
pub(crate) const RELATIVE_GATE: f64 = 0.1;

fn write_number(packed: &mut Vec<u8>, mut number: u32) {
    while number >= 0x80 {
        packed.push(number as u8 | 0x80);
        number >>= 7;
    }
    packed.push(number as u8);
}

fn read_number(packed: &mut &[u8]) -> Result<u32, Malformed> {
    let mut number = 0_u32;
    for place in 0..5 {
        let (byte, rest) = packed.split_first().ok_or(Malformed::CutShort)?;
        *packed = rest;
        let bits = u32::from(byte & 0x7f);
        if place == 4 && bits > 0x0f {
            return Err(Malformed::NumberTooLarge);
        }
        number |= bits << (7 * place);
        if byte & 0x80 == 0 {
            return Ok(number);
        }
    }
    Err(Malformed::NumberTooLarge)
}

#[cfg(test)]
mod tests {
    use super::*;

    // nornheim: SOFT-105
    #[test]
    fn packed_counts_that_end_inside_a_run_are_refused_as_cut_short() {
        // No empty steps, then three filled ones, of which one is there.
        assert_eq!(Counts::unpack(&[0, 3, 7]), Err(Malformed::CutShort));
    }

    // nornheim: SOFT-105
    #[test]
    fn packed_counts_that_run_past_the_loudest_step_are_refused() {
        // 749 empty steps (written as 0xED 0x05), then two filled ones.
        assert_eq!(
            Counts::unpack(&[0xed, 0x05, 2, 1, 1]),
            Err(Malformed::TooManySteps)
        );
    }

    // nornheim: SOFT-105
    #[test]
    fn packed_number_of_more_than_32_bits_is_refused_as_too_large() {
        assert_eq!(
            Counts::unpack(&[0, 1, 0xff, 0xff, 0xff, 0xff, 0x1f]),
            Err(Malformed::NumberTooLarge)
        );
    }

    // nornheim: SOFT-105
    #[test]
    fn block_louder_than_the_loudest_step_is_counted_in_the_loudest_step() {
        let mut counts = Counts::default();

        counts.count(power_of(25.0));

        // 749 empty steps, one filled, holding one block.
        assert_eq!(counts.pack(), [0xed, 0x05, 1, 1]);
    }
}
