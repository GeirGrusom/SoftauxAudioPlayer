//! The reference behaviour of the gain fixture: a gain with a fixed delay
//! (its latency) and one quieter echo (its tail).
//!
//! For each channel, with `x` the input and `g` the gain:
//!
//! ```text
//! d[n] = x[n - LATENCY_FRAMES]
//! y[n] = g * (d[n] + ECHO_LEVEL * d[n - TAIL_FRAMES])
//! ```

/// Frames by which the output lags the input.
pub const LATENCY_FRAMES: usize = 64;
/// Frames for which output continues after the input has stopped.
pub const TAIL_FRAMES: usize = 128;
/// Level of the echo relative to the direct signal. A power of two, so that
/// applying it is exact.
pub const ECHO_LEVEL: f32 = 0.25;

/// Input frames a channel has to remember.
pub const HISTORY_FRAMES: usize = LATENCY_FRAMES + TAIL_FRAMES;

/// The state of one channel: the last `HISTORY_FRAMES` input samples.
#[derive(Debug, Clone, PartialEq)]
pub struct Channel {
    history: Vec<f32>,
    /// Where the next input sample goes; also the oldest sample held.
    next: usize,
}

impl Default for Channel {
    fn default() -> Self {
        Self::new()
    }
}

impl Channel {
    pub fn new() -> Self {
        Self {
            history: vec![0.0; HISTORY_FRAMES],
            next: 0,
        }
    }

    /// Forgets all input, as after a seek. Does not allocate.
    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.next = 0;
    }

    /// Takes one input sample and returns the output sample for the same frame.
    pub fn step(&mut self, input: f32, gain: f32) -> f32 {
        // Before the write, `next` holds x[n - HISTORY_FRAMES].
        let echo = self.history[self.next];
        self.history[self.next] = input;
        // x[n - LATENCY_FRAMES] sits LATENCY_FRAMES behind the newest sample.
        let delayed_index = (self.next + HISTORY_FRAMES - LATENCY_FRAMES) % HISTORY_FRAMES;
        let delayed = self.history[delayed_index];
        self.next = (self.next + 1) % HISTORY_FRAMES;
        gain * (delayed + ECHO_LEVEL * echo)
    }

    /// The state as bytes, for `save-state`.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = (self.next as u32).to_le_bytes().to_vec();
        for sample in &self.history {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        bytes
    }

    /// Bytes `to_bytes` produces for one channel.
    pub const BYTES: usize = 4 + HISTORY_FRAMES * 4;

    /// Restores a state written by `to_bytes`. Returns `None` when the bytes
    /// are not such a state.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTES {
            return None;
        }
        let next = u32::from_le_bytes(bytes[..4].try_into().ok()?) as usize;
        if next >= HISTORY_FRAMES {
            return None;
        }
        let history = bytes[4..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|sample| f32::from_le_bytes(*sample))
            .collect();
        Some(Self { history, next })
    }
}

/// What the gain fixture, freshly prepared, outputs for `input` at a constant
/// `gain`. `input` holds one block, channel after channel; so does the result.
pub fn reference(input: &[f32], channels: usize, gain: f32) -> Vec<f32> {
    let frames = input.len() / channels;
    let mut output = Vec::with_capacity(input.len());
    for channel in 0..channels {
        let mut state = Channel::new();
        for sample in &input[channel * frames..][..frames] {
            output.push(state.step(*sample, gain));
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn impulse(frames: usize) -> Vec<f32> {
        let mut input = vec![0.0; frames];
        input[0] = 1.0;
        input
    }

    // nornheim: SOFT-5/AC3
    #[test]
    fn impulse_emerges_after_the_latency_scaled_by_the_gain() {
        let output = reference(&impulse(400), 1, 0.5);

        assert_eq!(output[LATENCY_FRAMES], 0.5);
    }

    // nornheim: SOFT-5/AC3
    #[test]
    fn output_before_the_latency_has_elapsed_is_silence() {
        let output = reference(&impulse(400), 1, 0.5);

        assert_eq!(output[..LATENCY_FRAMES], [0.0; LATENCY_FRAMES]);
    }

    // nornheim: SOFT-5/AC3
    #[test]
    fn echo_of_an_impulse_emerges_a_tail_length_after_the_direct_signal() {
        let output = reference(&impulse(400), 1, 0.5);

        assert_eq!(output[LATENCY_FRAMES + TAIL_FRAMES], 0.5 * ECHO_LEVEL);
    }

    // nornheim: SOFT-5/AC3
    #[test]
    fn output_after_the_tail_has_passed_is_silence() {
        let output = reference(&impulse(400), 1, 0.5);

        assert_eq!(output[LATENCY_FRAMES + TAIL_FRAMES + 1..], [0.0; 207]);
    }

    // nornheim: SOFT-5
    #[test]
    fn second_channel_is_processed_independently_of_the_first() {
        let mut input = impulse(400);
        input.extend(vec![0.0; 400]);

        let output = reference(&input, 2, 1.0);

        assert_eq!(output[400..], [0.0; 400]);
    }

    // nornheim: SOFT-5
    #[test]
    fn channel_restored_from_its_bytes_continues_with_the_same_output() {
        let mut original = Channel::new();
        for frame in 0..300 {
            original.step(frame as f32, 1.0);
        }

        let mut restored = Channel::from_bytes(&original.to_bytes()).unwrap();

        assert_eq!(restored.step(0.0, 1.0), original.step(0.0, 1.0));
    }

    // nornheim: SOFT-5
    #[test]
    fn channel_after_reset_equals_a_new_channel() {
        let mut channel = Channel::new();
        channel.step(1.0, 1.0);

        channel.reset();

        assert_eq!(channel, Channel::new());
    }

    // nornheim: SOFT-5
    #[test]
    fn bytes_of_the_wrong_length_are_not_a_channel_state() {
        assert_eq!(Channel::from_bytes(&[0; 10]), None);
    }
}
