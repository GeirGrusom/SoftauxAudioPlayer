//! The reference behaviour of the stretcher fixture: it changes the tempo
//! in the simplest way there is, by repeating frames or leaving them out, so
//! that what must come out can be worked out exactly.
//!
//! It keeps a place in its input, which starts at 0. For as long as that
//! place is inside the input given so far, it puts out the input frame the
//! place falls in and moves the place on by the tempo:
//!
//! ```text
//! y[m] = x[floor(place[m])]        place[m + 1] = place[m] + tempo
//! ```
//!
//! At a tempo of 0.5 every frame comes out twice; at 2, every other frame
//! comes out. It holds nothing back, so there is never anything to drain.
//! The pitch is not acted on: this is a fixture for the player's handling of
//! a stretcher, not for the sound of one.

/// What a call returns: the frames, channel after channel, and where in the
/// input the first of them is from.
#[derive(Debug, Clone, PartialEq)]
pub struct Stretched {
    pub samples: Vec<f32>,
    pub position: f64,
}

/// The state of the stretcher: how much input it has been given, and its
/// place in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Stretcher {
    channels: usize,
    /// Frames of input given so far.
    taken: u64,
    /// The place in the input the next output frame is from.
    place: f64,
}

impl Stretcher {
    pub fn new(channels: usize) -> Self {
        Self {
            channels: channels.max(1),
            taken: 0,
            place: 0.0,
        }
    }

    /// Forgets all input, as after a seek.
    pub fn reset(&mut self) {
        self.taken = 0;
        self.place = 0.0;
    }

    /// Takes a block, channel after channel, and returns the frames it gives
    /// at `tempo`.
    pub fn process(&mut self, samples: &[f32], tempo: f64) -> Stretched {
        let frames = samples.len() / self.channels;
        let before = self.taken;
        let end = (before + frames as u64) as f64;
        let position = self.place;

        let mut picked = Vec::new();
        while self.place < end {
            picked.push((self.place as u64 - before) as usize);
            self.place += tempo;
        }
        self.taken += frames as u64;

        let mut out = Vec::with_capacity(picked.len() * self.channels);
        for channel in 0..self.channels {
            let block = &samples[channel * frames..][..frames];
            out.extend(picked.iter().map(|&frame| block[frame]));
        }
        Stretched {
            samples: out,
            position,
        }
    }

    /// What is held back: nothing, from the place reached.
    pub fn drain(&self) -> Stretched {
        Stretched {
            samples: Vec::new(),
            position: self.place,
        }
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
}
