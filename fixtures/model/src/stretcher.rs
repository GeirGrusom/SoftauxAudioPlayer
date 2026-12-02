//! The reference behaviour of the stretcher fixture: it changes the tempo
//! in the simplest way there is, by repeating frames or leaving them out, so
//! that what must come out can be worked out exactly.
//!
//! It keeps a place in its input, which starts at 0. For as long as that
//! place is inside the input given so far, it takes the input frame the
//! place falls in and moves the place on by the tempo:
//!
//! ```text
//! y[m] = x[floor(place[m])]        place[m + 1] = place[m] + tempo
//! ```
//!
//! At a tempo of 0.5 every frame comes out twice; at 2, every other frame
//! comes out. The pitch is not acted on: this is a fixture for the player's
//! handling of a stretcher, not for the sound of one.
//!
//! A real stretcher holds audio back, and so does this one when told to:
//! with a hold of `h` frames, the last `h` frames it has made stay with it
//! until more are made or it is drained, which gives them up at most
//! [`DRAIN_FRAMES`] at a time.

use std::collections::VecDeque;

/// Index of the parameter giving the frames held back.
pub const PARAM_HOLD: u32 = 0;

/// The most frames one call to `drain` gives up.
pub const DRAIN_FRAMES: usize = 256;

/// What a call returns: the frames, channel after channel, and where in the
/// input the first of them is from.
#[derive(Debug, Clone, PartialEq)]
pub struct Stretched {
    pub samples: Vec<f32>,
    pub position: f64,
}

/// A frame that has been made and not yet given up.
#[derive(Debug, Clone, PartialEq)]
struct Made {
    /// One sample for each channel.
    samples: Vec<f32>,
    /// Where in the input it is from.
    position: f64,
}

/// The state of the stretcher: how much input it has been given, its place
/// in it, and the frames it holds.
#[derive(Debug, Clone, PartialEq)]
pub struct Stretcher {
    channels: usize,
    hold: usize,
    /// Frames of input given so far.
    taken: u64,
    /// The place in the input the next frame made is from.
    place: f64,
    held: VecDeque<Made>,
}

impl Stretcher {
    /// A stretcher that holds nothing back.
    pub fn new(channels: usize) -> Self {
        Self::holding(channels, 0)
    }

    /// A stretcher that holds the last `hold` frames it has made.
    pub fn holding(channels: usize, hold: usize) -> Self {
        Self {
            channels: channels.max(1),
            hold,
            taken: 0,
            place: 0.0,
            held: VecDeque::new(),
        }
    }

    /// Forgets all input, as after a seek.
    pub fn reset(&mut self) {
        self.taken = 0;
        self.place = 0.0;
        self.held.clear();
    }

    /// Takes a block, channel after channel, and returns the frames that are
    /// ready at `tempo`.
    pub fn process(&mut self, samples: &[f32], tempo: f64) -> Stretched {
        let frames = samples.len() / self.channels;
        let before = self.taken;
        let end = (before + frames as u64) as f64;
        while self.place < end {
            let frame = (self.place as u64 - before) as usize;
            self.held.push_back(Made {
                samples: (0..self.channels)
                    .map(|channel| samples[channel * frames + frame])
                    .collect(),
                position: self.place,
            });
            self.place += tempo;
        }
        self.taken += frames as u64;

        let ready = self.held.len().saturating_sub(self.hold);
        self.give_up(ready)
    }

    /// Gives up frames that are held back, at most [`DRAIN_FRAMES`] of them.
    pub fn drain(&mut self) -> Stretched {
        let ready = self.held.len().min(DRAIN_FRAMES);
        self.give_up(ready)
    }

    /// Takes the first `count` frames held and lays them out channel after
    /// channel. With none to give, the position is that of the next frame
    /// there will be.
    fn give_up(&mut self, count: usize) -> Stretched {
        let position = self.held.front().map_or(self.place, |made| made.position);
        let given: Vec<Made> = self.held.drain(..count).collect();
        let mut samples = Vec::with_capacity(count * self.channels);
        for channel in 0..self.channels {
            samples.extend(given.iter().map(|made| made.samples[channel]));
        }
        Stretched { samples, position }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempo_of_a_half_gives_every_frame_twice() {
        let mut stretcher = Stretcher::new(1);

        let stretched = stretcher.process(&[1.0, 2.0, 3.0], 0.5);

        assert_eq!(stretched.samples, [1.0, 1.0, 2.0, 2.0, 3.0, 3.0]);
    }

    #[test]
    fn tempo_of_two_gives_every_other_frame() {
        let mut stretcher = Stretcher::new(1);

        let stretched = stretcher.process(&[1.0, 2.0, 3.0, 4.0, 5.0], 2.0);

        assert_eq!(stretched.samples, [1.0, 3.0, 5.0]);
    }

    #[test]
    fn frames_left_out_at_the_end_of_a_block_are_counted_into_the_next() {
        let mut stretcher = Stretcher::new(1);
        stretcher.process(&[1.0, 2.0, 3.0], 2.0);

        let stretched = stretcher.process(&[4.0, 5.0, 6.0], 2.0);

        assert_eq!(stretched.samples, [5.0]);
    }

    #[test]
    fn position_of_a_block_is_the_place_in_the_input_of_its_first_frame() {
        let mut stretcher = Stretcher::new(1);
        stretcher.process(&[1.0, 2.0, 3.0], 2.0);

        let stretched = stretcher.process(&[4.0, 5.0, 6.0], 2.0);

        assert_eq!(stretched.position, 4.0);
    }

    #[test]
    fn channels_are_stretched_alike_and_stay_channel_after_channel() {
        let mut stretcher = Stretcher::new(2);

        let stretched = stretcher.process(&[1.0, 2.0, 10.0, 20.0], 0.5);

        assert_eq!(
            stretched.samples,
            [1.0, 1.0, 2.0, 2.0, 10.0, 10.0, 20.0, 20.0]
        );
    }

    #[test]
    fn input_after_a_reset_is_counted_from_the_start() {
        let mut stretcher = Stretcher::new(1);
        stretcher.process(&[1.0, 2.0, 3.0], 2.0);
        stretcher.reset();

        let stretched = stretcher.process(&[4.0, 5.0, 6.0], 2.0);

        assert_eq!(
            stretched,
            Stretched {
                samples: vec![4.0, 6.0],
                position: 0.0
            }
        );
    }

    #[test]
    fn last_frames_made_are_held_back_by_a_stretcher_that_holds() {
        let mut stretcher = Stretcher::holding(1, 2);

        let stretched = stretcher.process(&[1.0, 2.0, 3.0, 4.0, 5.0], 1.0);

        assert_eq!(stretched.samples, [1.0, 2.0, 3.0]);
    }

    #[test]
    fn frames_held_back_come_first_in_the_next_block_with_their_position() {
        let mut stretcher = Stretcher::holding(1, 2);
        stretcher.process(&[1.0, 2.0, 3.0, 4.0, 5.0], 1.0);

        let stretched = stretcher.process(&[6.0, 7.0], 1.0);

        assert_eq!(
            stretched,
            Stretched {
                samples: vec![4.0, 5.0],
                position: 3.0
            }
        );
    }

    #[test]
    fn draining_gives_up_the_frames_held_back() {
        let mut stretcher = Stretcher::holding(1, 2);
        stretcher.process(&[1.0, 2.0, 3.0, 4.0, 5.0], 1.0);

        let stretched = stretcher.drain();

        assert_eq!(
            stretched,
            Stretched {
                samples: vec![4.0, 5.0],
                position: 3.0
            }
        );
    }

    #[test]
    fn draining_more_than_one_call_gives_takes_as_many_calls_as_it_needs() {
        let mut stretcher = Stretcher::holding(1, DRAIN_FRAMES + 10);
        stretcher.process(&vec![1.0; DRAIN_FRAMES + 10], 1.0);
        stretcher.drain();

        let stretched = stretcher.drain();

        assert_eq!(stretched.samples.len(), 10);
    }
}
