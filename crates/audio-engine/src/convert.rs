//! Conversion from what a decoder produces to the pipeline format: 32-bit
//! float at the output's sample rate and channel count.
//!
//! This is the one place in the player where audio is resampled. It runs on
//! the decode thread, once per track, straight after decoding. When the
//! source already has the output's rate and channel count the samples pass
//! through untouched.
//!
//! A resampled track has exactly its source length times the rate ratio,
//! rounded up, and starts where the source starts, to within a fraction of a
//! frame: the resampler's delay is removed, and that delay is not a whole
//! number of output frames.

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Async, FixedAsync, Indexing, Resampler, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};

/// Input frames the resampler takes per step.
const RESAMPLER_CHUNK: usize = 1024;

/// How each output channel is mixed from the input channels.
#[derive(Debug, Clone, PartialEq)]
struct ChannelMap {
    /// `weights[out][in]`.
    weights: Vec<Vec<f32>>,
    identity: bool,
}

/// Level at which a centre or surround channel is mixed into a stereo side.
const MIX_LEVEL: f32 = std::f32::consts::FRAC_1_SQRT_2;

impl ChannelMap {
    /// The mapping from `from` channels to `to` channels, both in the
    /// conventional WAV order.
    fn new(from: usize, to: usize) -> Self {
        let mut weights = vec![vec![0.0; from]; to];
        match (from, to) {
            // Mono goes to the front pair at full level.
            (1, to) if to >= 2 => {
                weights[0][0] = 1.0;
                weights[1][0] = 1.0;
            }
            // Anything down to mono is the average of the front pair, or of
            // all channels when there is no pair.
            (from, 1) => {
                let mixed = from.min(2);
                for weight in &mut weights[0][..mixed] {
                    *weight = 1.0 / mixed as f32;
                }
            }
            // 5.1 (L R C LFE Ls Rs) and 7.1 (L R C LFE Lb Rb Ls Rs) down to
            // stereo: centre and surrounds are mixed in, the LFE is left out.
            (6 | 8, 2) => {
                for (side, mix) in weights.iter_mut().enumerate() {
                    mix[side] = 1.0;
                    mix[2] = MIX_LEVEL;
                    for surround in (4 + side..from).step_by(2) {
                        mix[surround] = MIX_LEVEL;
                    }
                }
            }
            // Otherwise channels keep their positions; input channels the
            // output does not have are dropped, output channels the input
            // does not have are silent.
            (from, _) => {
                for (channel, mix) in weights.iter_mut().enumerate().take(from) {
                    mix[channel] = 1.0;
                }
            }
        }
        Self {
            identity: from == to,
            weights,
        }
    }

    /// Maps a block given channel after channel into frames with the channels
    /// of each frame next to each other, appended to `out`.
    fn apply(&self, planar: &[f32], out: &mut Vec<f32>) {
        let from = self.weights.first().map_or(1, Vec::len).max(1);
        let frames = planar.len() / from;
        out.reserve(frames * self.weights.len());
        for frame in 0..frames {
            for (channel, weights) in self.weights.iter().enumerate() {
                let sample = if self.identity {
                    // Passed through untouched, so that a source in the output
                    // format reaches the device bit for bit.
                    planar[channel * frames + frame]
                } else {
                    weights
                        .iter()
                        .enumerate()
                        .map(|(input, weight)| planar[input * frames + frame] * weight)
                        .sum()
                };
                out.push(sample);
            }
        }
    }
}

struct Resampling {
    resampler: Async<f32>,
    channels: usize,
    from_rate: u32,
    to_rate: u32,
    /// Mapped input frames not yet resampled.
    pending: Vec<f32>,
    scratch: Vec<f32>,
    /// Output frames still to be discarded: the resampler's own delay.
    to_trim: usize,
    frames_in: u64,
    frames_out: u64,
}

impl Resampling {
    fn new(from_rate: u32, to_rate: u32, channels: usize) -> Self {
        let parameters = SincInterpolationParameters {
            sinc_len: 256,
            // None lets the library choose the cutoff that suits the window.
            f_cutoff: None,
            oversampling_factor: 256,
            interpolation: SincInterpolationType::Cubic,
            window: WindowFunction::BlackmanHarris2,
        };
        let ratio = f64::from(to_rate) / f64::from(from_rate);
        let resampler = Async::<f32>::new_sinc(
            ratio,
            1.0,
            &parameters,
            RESAMPLER_CHUNK,
            channels,
            FixedAsync::Input,
        )
        .expect("the resampler accepts any rate pair and channel count the engine allows");
        let scratch = vec![0.0; resampler.output_frames_max() * channels];
        Self {
            to_trim: resampler.output_delay(),
            resampler,
            channels,
            from_rate,
            to_rate,
            pending: Vec::new(),
            scratch,
            frames_in: 0,
            frames_out: 0,
        }
    }

    /// Output frames the input so far amounts to. Worked out in whole
    /// numbers: the ratio as a fraction is a hair off for some pairs of
    /// rates, 88.2 kHz to 48 kHz among them, and rounding up then gives a
    /// frame too many.
    fn frames_owed(&self) -> u64 {
        (self.frames_in * u64::from(self.to_rate)).div_ceil(u64::from(self.from_rate))
    }

    /// Resamples `frames` frames from the start of `pending`. With `partial`
    /// those are all there is and the resampler pads them with silence.
    fn step(&mut self, frames: usize, partial: bool, limit: Option<u64>, out: &mut Vec<f32>) {
        let input = InterleavedSlice::new(
            &self.pending,
            self.channels,
            self.pending.len() / self.channels,
        )
        .expect("pending holds whole frames");
        let capacity = self.scratch.len() / self.channels;
        let mut output = InterleavedSlice::new_mut(&mut self.scratch, self.channels, capacity)
            .expect("scratch holds whole frames");
        let indexing = Indexing {
            input_offset: 0,
            output_offset: 0,
            partial_len: partial.then_some(frames),
            active_channels_mask: None,
        };
        let (_, produced) = self
            .resampler
            .process_into_buffer(&input, &mut output, Some(&indexing))
            .expect("the buffers have the sizes the resampler asked for");
        self.pending.drain(..frames * self.channels);

        let trimmed = produced.min(self.to_trim);
        self.to_trim -= trimmed;
        let mut keep = produced - trimmed;
        if let Some(limit) = limit {
            keep = keep.min((limit - self.frames_out) as usize);
        }
        out.extend_from_slice(&self.scratch[trimmed * self.channels..][..keep * self.channels]);
        self.frames_out += keep as u64;
    }

    fn push(&mut self, out: &mut Vec<f32>) {
        loop {
            let needed = self.resampler.input_frames_next();
            if self.pending.len() / self.channels < needed {
                return;
            }
            self.step(needed, false, None, out);
        }
    }

    /// Brings out the rest of the audio: what is pending, and what is still
    /// inside the resampler.
    fn finish(&mut self, out: &mut Vec<f32>) {
        let owed = self.frames_owed();
        let remaining = self.pending.len() / self.channels;
        if remaining > 0 {
            self.step(remaining, true, Some(owed), out);
        }
        while self.frames_out < owed {
            self.step(0, true, Some(owed), out);
        }
    }
}

/// Converts one track from its source format to the pipeline format.
pub struct Converter {
    map: ChannelMap,
    source_channels: usize,
    resampling: Option<Resampling>,
    mapped: Vec<f32>,
}

impl Converter {
    pub fn new(
        source_rate: u32,
        source_channels: u32,
        output_rate: u32,
        output_channels: u16,
    ) -> Self {
        let source_channels = source_channels.max(1) as usize;
        let output_channels = usize::from(output_channels.max(1));
        Self {
            map: ChannelMap::new(source_channels, output_channels),
            source_channels,
            resampling: (source_rate != output_rate)
                .then(|| Resampling::new(source_rate, output_rate, output_channels)),
            mapped: Vec::new(),
        }
    }

    /// Converts a block as a decoder returns it (channel after channel) and
    /// appends the result to `out` as frames with the channels of each frame
    /// next to each other. When resampling, some of the audio comes out with
    /// a later block or with [`Converter::finish`].
    pub fn push(&mut self, block: &[f32], out: &mut Vec<f32>) {
        match &mut self.resampling {
            None => self.map.apply(block, out),
            Some(resampling) => {
                self.mapped.clear();
                self.map.apply(block, &mut self.mapped);
                resampling.frames_in += (block.len() / self.source_channels) as u64;
                resampling.pending.extend_from_slice(&self.mapped);
                resampling.push(out);
            }
        }
    }

    /// Appends whatever audio is still held back, at the end of the track.
    /// The track's total length comes out as its source length times the
    /// rate ratio, rounded up.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        if let Some(resampling) = &mut self.resampling {
            resampling.finish(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn converted(mut converter: Converter, blocks: &[&[f32]]) -> Vec<f32> {
        let mut out = Vec::new();
        for block in blocks {
            converter.push(block, &mut out);
        }
        converter.finish(&mut out);
        out
    }

    /// A sine at `frequency`, one channel.
    fn sine(frequency: f64, rate: u32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|frame| {
                (frame as f64 * frequency * std::f64::consts::TAU / f64::from(rate)).sin() as f32
            })
            .collect()
    }

    // nornheim: SOFT-13/AC16
    #[test]
    fn block_in_the_output_format_comes_out_with_the_same_bits_frame_by_frame() {
        // Left then right, as a decoder returns them.
        let block = [0.1, 0.2, 0.3, -0.1, -0.2, -0.3];

        let out = converted(Converter::new(48_000, 2, 48_000, 2), &[&block]);

        assert_eq!(out, [0.1, -0.1, 0.2, -0.2, 0.3, -0.3]);
    }

    // nornheim: SOFT-13/AC8
    #[test]
    fn mono_source_is_put_in_both_channels_of_a_stereo_output() {
        let out = converted(Converter::new(48_000, 1, 48_000, 2), &[&[0.5, -0.25]]);

        assert_eq!(out, [0.5, 0.5, -0.25, -0.25]);
    }

    // nornheim: SOFT-13/AC8
    #[test]
    fn stereo_source_is_averaged_for_a_mono_output() {
        let out = converted(
            Converter::new(48_000, 2, 48_000, 1),
            &[&[0.5, 1.0, 0.25, 0.0]],
        );

        assert_eq!(out, [0.375, 0.5]);
    }

    // nornheim: SOFT-13/AC8
    #[test]
    fn surround_source_is_mixed_down_to_stereo_without_the_lfe() {
        // One frame of 5.1: L R C LFE Ls Rs.
        let frame = [0.25, 0.5, 0.125, 1.0, 0.0625, 0.03125];

        let out = converted(Converter::new(48_000, 6, 48_000, 2), &[&frame]);

        assert_eq!(
            out,
            [
                0.25 + 0.125 * MIX_LEVEL + 0.0625 * MIX_LEVEL,
                0.5 + 0.125 * MIX_LEVEL + 0.03125 * MIX_LEVEL,
            ]
        );
    }

    // nornheim: SOFT-13/AC8
    #[test]
    fn stereo_source_fills_the_front_pair_of_a_wider_output_and_leaves_the_rest_silent() {
        let out = converted(Converter::new(48_000, 2, 48_000, 4), &[&[0.5, 0.25]]);

        assert_eq!(out, [0.5, 0.25, 0.0, 0.0]);
    }

    // nornheim: SOFT-13/AC18
    #[test]
    fn resampled_track_has_its_source_length_times_the_rate_ratio_rounded_up() {
        let source = sine(1000.0, 44_100, 10_000);

        let out = converted(Converter::new(44_100, 1, 48_000, 1), &[&source]);

        // 10 000 * 48 000 / 44 100 = 10 884.35...
        assert_eq!(out.len(), 10_885);
    }

    // nornheim: SOFT-116
    #[test]
    fn resampled_track_whose_length_times_the_rate_ratio_is_whole_has_that_length() {
        let source = sine(1000.0, 88_200, 88_200);

        let out = converted(Converter::new(88_200, 1, 48_000, 1), &[&source]);

        assert_eq!(out.len(), 48_000);
    }

    // nornheim: SOFT-13/AC8
    #[test]
    fn resampled_tone_keeps_its_level() {
        let source = sine(1000.0, 44_100, 20_000);

        let out = converted(Converter::new(44_100, 1, 48_000, 1), &[&source]);

        // Measured away from the two ends, where the tone starts and stops
        // abruptly. A full-scale sine has an RMS level of 1/sqrt(2).
        let middle = &out[1000..20_200];
        let rms = (middle
            .iter()
            .map(|sample| f64::from(*sample).powi(2))
            .sum::<f64>()
            / middle.len() as f64)
            .sqrt();
        assert!(
            (rms - std::f64::consts::FRAC_1_SQRT_2).abs() < 0.001,
            "RMS was {rms}"
        );
    }

    // nornheim: SOFT-13/AC8
    #[test]
    fn resampled_tone_keeps_its_frequency() {
        let source = sine(1000.0, 44_100, 20_000);

        let out = converted(Converter::new(44_100, 1, 48_000, 1), &[&source]);

        // 19 200 frames at 48 kHz are 0.4 s, which is 400 cycles of 1 kHz.
        let rising_crossings = out[1000..20_200]
            .windows(2)
            .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
            .count();
        assert_eq!(rising_crossings, 400);
    }

    // nornheim: SOFT-13/AC18
    #[test]
    fn resampled_click_lands_within_a_frame_of_its_place_in_the_source() {
        let mut source = vec![0.0; 10_000];
        source[4410] = 1.0;

        let out = converted(Converter::new(44_100, 1, 48_000, 1), &[&source]);

        // Frame 4410 at 44.1 kHz is frame 4800 at 48 kHz. The resampler's own
        // delay is not a whole number of output frames, so what is left after
        // it has been removed is a fraction of a frame.
        let peak = out
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .map(|(frame, _)| frame);
        assert!(
            matches!(peak, Some(4799..=4801)),
            "the click peaked at frame {peak:?}"
        );
    }

    // nornheim: SOFT-13/AC8
    #[test]
    fn resampling_in_small_blocks_gives_the_same_samples_as_in_one_block() {
        let source = sine(440.0, 44_100, 9_000);
        let pieces: Vec<&[f32]> = source.chunks(700).collect();

        let in_pieces = converted(Converter::new(44_100, 1, 48_000, 1), &pieces);

        assert_eq!(
            in_pieces,
            converted(Converter::new(44_100, 1, 48_000, 1), &[&source])
        );
    }

    // nornheim: SOFT-13/AC18
    #[test]
    fn resampling_down_gives_the_shorter_length() {
        let source = sine(1000.0, 96_000, 9_600);

        let out = converted(Converter::new(96_000, 1, 48_000, 1), &[&source]);

        assert_eq!(out.len(), 4_800);
    }

    // nornheim: SOFT-13/AC8
    #[test]
    fn resampled_stereo_keeps_each_channel_in_its_place() {
        let mut source = sine(1000.0, 44_100, 8_000);
        source.extend(vec![0.0; 8_000]);

        let out = converted(Converter::new(44_100, 2, 48_000, 2), &[&source]);

        let right_peak = out
            .iter()
            .skip(1)
            .step_by(2)
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        assert_eq!(right_peak, 0.0);
    }
}
