//! The reference behaviour of the rate fixture: an effect that changes how
//! fast audio plays in the simplest way there is, by repeating frames or
//! leaving them out, so that what must come out can be worked out exactly.
//!
//! It keeps a place in its input, which starts at 0. For as long as that
//! place is inside the input it has been given, it takes the input frame
//! the place falls in and moves the place on by the tempo:
//!
//! ```text
//! y[m] = x[floor(place[m])]        place[m + 1] = place[m] + tempo
//! ```
//!
//! At a tempo of 0.5 every frame comes out twice; at 2, every other frame
//! comes out. It holds nothing back and has no latency.
//!
//! It gives back no more frames from a call than there is room for. What
//! that leaves of the block it does not read, and is given again.

/// Index of the parameter giving the tempo.
pub const PARAM_TEMPO: u32 = 0;

/// The state of the effect: how much of its input it has read, and its
/// place in it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rate {
    /// Frames of input read so far.
    read: u64,
    /// The place in the input the next frame made is from.
    place: f64,
}

impl Rate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets all input, as after a seek.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Takes a block of `channels` channels, laid out channel after channel,
    /// and puts the frames it makes of it at `tempo` in `output`, laid out
    /// the same way, in place of what was there: `room` frames at most.
    /// Returns how many frames of the block it read.
    pub fn process(
        &mut self,
        block: &[f32],
        channels: usize,
        tempo: f64,
        room: usize,
        output: &mut Vec<f32>,
    ) -> usize {
        let frames = block.len() / channels;
        let end = (self.read + frames as u64) as f64;
        let mut place = self.place;
        let mut made = 0;
        while place < end && made < room {
            made += 1;
            place += tempo;
        }
        // With no room left, the frame the next one is from is still to
        // be read.
        let read = if place >= end {
            frames
        } else {
            (place as u64 - self.read) as usize
        };

        output.clear();
        for channel in 0..channels {
            let mut from = self.place;
            for _ in 0..made {
                output.push(block[channel * frames + (from as u64 - self.read) as usize]);
                from += tempo;
            }
        }
        self.place = place;
        self.read += read as u64;
        read
    }
}

/// What the effect makes of the whole of `input`, laid out channel after
/// channel, at one tempo.
pub fn whole(input: &[f32], channels: usize, tempo: f64) -> Vec<f32> {
    let mut output = Vec::new();
    Rate::new().process(input, channels, tempo, usize::MAX, &mut output);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempo_of_a_half_gives_every_frame_twice() {
        assert_eq!(
            whole(&[1.0, 2.0, 3.0], 1, 0.5),
            [1.0, 1.0, 2.0, 2.0, 3.0, 3.0]
        );
    }

    #[test]
    fn tempo_of_two_gives_every_other_frame() {
        assert_eq!(whole(&[1.0, 2.0, 3.0, 4.0, 5.0], 1, 2.0), [1.0, 3.0, 5.0]);
    }

    #[test]
    fn channels_are_each_made_of_their_own_frames() {
        assert_eq!(
            whole(&[1.0, 2.0, 10.0, 20.0], 2, 0.5),
            [1.0, 1.0, 2.0, 2.0, 10.0, 10.0, 20.0, 20.0]
        );
    }

    #[test]
    fn block_with_room_for_part_of_what_it_makes_is_read_as_far_as_that_part_is_from() {
        let mut rate = Rate::new();
        let mut output = Vec::new();

        // Room for three frames: the first frame twice and the second once.
        let read = rate.process(&[1.0, 2.0, 3.0], 1, 0.5, 3, &mut output);

        assert_eq!((read, output), (1, vec![1.0, 1.0, 2.0]));
    }

    #[test]
    fn input_given_in_pieces_with_little_room_comes_out_as_the_whole_does() {
        let input: Vec<f32> = (0..50).map(|frame| frame as f32).collect();
        let mut rate = Rate::new();
        let mut made = Vec::new();
        let mut output = Vec::new();
        let mut from = 0;
        while from < input.len() {
            let to = (from + 7).min(input.len());
            from += rate.process(&input[from..to], 1, 0.75, 4, &mut output);
            made.extend_from_slice(&output);
        }

        assert_eq!(made, whole(&input, 1, 0.75));
    }
}
