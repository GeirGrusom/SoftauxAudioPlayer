//! Turning audio into what a visualizer is given with each frame.
//!
//! What `audio-frame` holds, exactly:
//!
//! - `waveform`: the latest [`WINDOW`] frames, channel after channel.
//! - `spectrum`: [`WINDOW`]` / 2` linear magnitudes of the channels mixed to
//!   one, from a Hann-windowed transform, scaled so that a sine of amplitude
//!   A at the centre of a bin has magnitude A. Bin `k` is at
//!   `k * sample-rate / WINDOW` Hz.
//! - `bands`: [`BANDS`] values, each the largest magnitude among the bins of
//!   one band. The bands divide 20 Hz to 20 kHz (or half the sample rate, if
//!   that is lower) into equal steps of pitch.
//! - `peak`: for each channel, the largest absolute sample in the window.
//! - `rms`: for each channel, the root of the mean of the squared samples.
//!
//! Fewer frames than a window are taken to follow silence.

use std::f32::consts::PI;

use crate::visualizer::AudioFrame;

/// How many frames an audio frame covers: 43 ms at 48 kHz.
pub const WINDOW: usize = 2048;

/// How many bands the spectrum is reduced to.
pub const BANDS: usize = 32;

/// The frequency the lowest band starts at.
pub const LOWEST_HZ: f32 = 20.0;

/// The frequency the highest band ends at, when the sample rate allows.
pub const HIGHEST_HZ: f32 = 20_000.0;

/// The frequency the band `band` starts at, for audio at `sample_rate`.
/// Band [`BANDS`] is where the last band ends.
pub fn band_edge(band: usize, sample_rate: u32) -> f32 {
    let highest = HIGHEST_HZ.min(sample_rate as f32 / 2.0);
    LOWEST_HZ * (highest / LOWEST_HZ).powf(band as f32 / BANDS as f32)
}

/// The band a frequency falls in, for audio at `sample_rate`. Frequencies
/// outside the bands fall in the first or the last.
pub fn band_of(frequency: f32, sample_rate: u32) -> usize {
    (0..BANDS)
        .rev()
        .find(|band| frequency >= band_edge(*band, sample_rate))
        .unwrap_or(0)
}

/// Transforms `WINDOW` complex values in place: the discrete Fourier
/// transform, by the radix-2 method.
fn transform(real: &mut [f32; WINDOW], imaginary: &mut [f32; WINDOW]) {
    // The values are put in the order the method works through them.
    let bits = WINDOW.trailing_zeros();
    for index in 0..WINDOW {
        let reversed = index.reverse_bits() >> (usize::BITS - bits);
        if index < reversed {
            real.swap(index, reversed);
            imaginary.swap(index, reversed);
        }
    }
    let mut size = 2;
    while size <= WINDOW {
        let half = size / 2;
        let step = -2.0 * PI / size as f32;
        for start in (0..WINDOW).step_by(size) {
            for offset in 0..half {
                let (sine, cosine) = (step * offset as f32).sin_cos();
                let (low, high) = (start + offset, start + offset + half);
                let turned_real = real[high] * cosine - imaginary[high] * sine;
                let turned_imaginary = real[high] * sine + imaginary[high] * cosine;
                real[high] = real[low] - turned_real;
                imaginary[high] = imaginary[low] - turned_imaginary;
                real[low] += turned_real;
                imaginary[low] += turned_imaginary;
            }
        }
        size *= 2;
    }
}

/// Works out audio frames. It keeps its working memory between frames.
pub struct Analyzer {
    /// The Hann window.
    window: Box<[f32; WINDOW]>,
    real: Box<[f32; WINDOW]>,
    imaginary: Box<[f32; WINDOW]>,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    pub fn new() -> Self {
        let mut window = Box::new([0.0; WINDOW]);
        for (index, value) in window.iter_mut().enumerate() {
            *value = 0.5 - 0.5 * (2.0 * PI * index as f32 / WINDOW as f32).cos();
        }
        Self {
            window,
            real: Box::new([0.0; WINDOW]),
            imaginary: Box::new([0.0; WINDOW]),
        }
    }

    /// The audio frame for the frames in `samples`, which holds the
    /// channels of each frame next to each other. The latest [`WINDOW`]
    /// frames are used.
    pub fn frame(&mut self, samples: &[f32], channels: usize, sample_rate: u32) -> AudioFrame {
        let channels = channels.max(1);
        let frames = (samples.len() / channels).min(WINDOW);
        let samples = &samples[samples.len() - frames * channels..];
        // Where the frames go in the window: at its end, after silence.
        let lead = WINDOW - frames;

        let mut waveform = vec![0.0; WINDOW * channels];
        let mut peak = vec![0.0f32; channels];
        let mut squares = vec![0.0f64; channels];
        self.real.fill(0.0);
        self.imaginary.fill(0.0);
        for (frame, values) in samples.chunks_exact(channels).enumerate() {
            let mut mixed = 0.0;
            for (channel, value) in values.iter().enumerate() {
                // What is not a number is taken as silence.
                let value = if value.is_finite() { *value } else { 0.0 };
                waveform[channel * WINDOW + lead + frame] = value;
                peak[channel] = peak[channel].max(value.abs());
                squares[channel] += f64::from(value) * f64::from(value);
                mixed += value;
            }
            let position = lead + frame;
            self.real[position] = mixed / channels as f32 * self.window[position];
        }

        transform(&mut self.real, &mut self.imaginary);
        // A Hann window lets half of a sine through; two bins, one on each
        // side of the spectrum, share it.
        let scale = 4.0 / WINDOW as f32;
        let spectrum: Vec<f32> = (0..WINDOW / 2)
            .map(|bin| self.real[bin].hypot(self.imaginary[bin]) * scale)
            .collect();

        let bin_width = sample_rate as f32 / WINDOW as f32;
        let bands = (0..BANDS)
            .map(|band| {
                let first = (band_edge(band, sample_rate) / bin_width).round() as usize;
                let end = (band_edge(band + 1, sample_rate) / bin_width).round() as usize;
                // A band narrower than a bin takes the bin it lies in.
                let first = first.min(spectrum.len() - 1);
                let end = end.clamp(first + 1, spectrum.len());
                spectrum[first..end].iter().copied().fold(0.0, f32::max)
            })
            .collect();

        AudioFrame {
            sample_rate,
            channels: channels as u32,
            waveform,
            spectrum,
            bands,
            peak,
            rms: squares
                .iter()
                .map(|sum| (sum / WINDOW as f64).sqrt() as f32)
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// A sine of `amplitude` with `cycles` whole cycles in a window, on one
    /// channel.
    fn sine(cycles: usize, amplitude: f32) -> Vec<f32> {
        (0..WINDOW)
            .map(|frame| {
                amplitude * (2.0 * PI * cycles as f32 * frame as f32 / WINDOW as f32).sin()
            })
            .collect()
    }

    fn analyze(samples: &[f32], channels: usize) -> AudioFrame {
        Analyzer::new().frame(samples, channels, RATE)
    }

    fn close(value: f32, expected: f32) -> bool {
        (value - expected).abs() <= 0.01 * expected.abs().max(0.01)
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn sine_at_the_centre_of_a_bin_has_its_amplitude_as_that_bins_magnitude() {
        let frame = analyze(&sine(64, 0.5), 1);

        assert!(
            close(frame.spectrum[64], 0.5),
            "bin 64 was {}",
            frame.spectrum[64]
        );
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn sine_at_the_centre_of_a_bin_leaves_bins_away_from_it_empty() {
        let frame = analyze(&sine(64, 0.5), 1);

        let elsewhere = frame
            .spectrum
            .iter()
            .enumerate()
            .filter(|(bin, _)| bin.abs_diff(64) > 2)
            .map(|(_, magnitude)| *magnitude)
            .fold(0.0, f32::max);
        assert!(
            elsewhere < 0.001,
            "the largest other magnitude was {elsewhere}"
        );
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn spectrum_matches_a_transform_worked_out_term_by_term() {
        // A signal with several components and no symmetry.
        let samples: Vec<f32> = (0..WINDOW)
            .map(|frame| {
                let time = frame as f32 / WINDOW as f32;
                0.4 * (2.0 * PI * 3.0 * time).sin()
                    + 0.3 * (2.0 * PI * 117.5 * time + 1.0).cos()
                    + 0.1 * time
            })
            .collect();

        let frame = analyze(&samples, 1);

        let window = |frame: usize| 0.5 - 0.5 * (2.0 * PI * frame as f32 / WINDOW as f32).cos();
        let reference = |bin: usize| {
            let (mut real, mut imaginary) = (0.0f64, 0.0f64);
            for (frame, sample) in samples.iter().enumerate() {
                let angle = -2.0 * std::f64::consts::PI * bin as f64 * frame as f64 / WINDOW as f64;
                let value = f64::from(sample * window(frame));
                real += value * angle.cos();
                imaginary += value * angle.sin();
            }
            (real.hypot(imaginary) * 4.0 / WINDOW as f64) as f32
        };
        let worst = [0, 1, 3, 117, 118, 500, 1023]
            .into_iter()
            .map(|bin| (frame.spectrum[bin] - reference(bin)).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-4, "the largest difference was {worst}");
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn band_holding_a_sines_frequency_has_the_sines_amplitude() {
        // 64 cycles in a window at 48 kHz is 1500 Hz.
        let frame = analyze(&sine(64, 0.5), 1);

        let band = band_of(1500.0, RATE);
        assert!(
            close(frame.bands[band], 0.5),
            "band {band} was {}",
            frame.bands[band]
        );
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn bands_two_away_from_a_sines_frequency_are_empty() {
        let frame = analyze(&sine(64, 0.5), 1);

        let band = band_of(1500.0, RATE);
        let elsewhere = frame
            .bands
            .iter()
            .enumerate()
            .filter(|(other, _)| other.abs_diff(band) > 1)
            .map(|(_, level)| *level)
            .fold(0.0, f32::max);
        assert!(elsewhere < 0.001, "the largest other band was {elsewhere}");
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn bands_run_from_twenty_hertz_to_twenty_kilohertz_in_equal_steps_of_pitch() {
        let edges = [0, BANDS / 2, BANDS].map(|band| band_edge(band, RATE));

        // The middle edge is the geometric mean of the two ends.
        assert!(
            close(edges[0], 20.0) && close(edges[2], 20_000.0) && close(edges[1], 632.46),
            "the edges were {edges:?}"
        );
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn bands_end_at_half_the_sample_rate_when_that_is_below_twenty_kilohertz() {
        assert!(close(band_edge(BANDS, 22_050), 11_025.0));
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn peak_of_a_sine_is_its_amplitude() {
        // A quarter of the way through a cycle the sine is at its top.
        let frame = analyze(&sine(64, 0.5), 1);

        assert!(close(frame.peak[0], 0.5), "the peak was {}", frame.peak[0]);
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn rms_of_a_sine_is_its_amplitude_over_the_root_of_two() {
        let frame = analyze(&sine(64, 0.5), 1);

        assert!(
            close(frame.rms[0], 0.5 / 2.0f32.sqrt()),
            "the level was {}",
            frame.rms[0]
        );
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn levels_are_worked_out_for_each_channel_by_itself() {
        // The left channel carries a sine, the right one a constant.
        let samples: Vec<f32> = sine(64, 0.5)
            .into_iter()
            .flat_map(|left| [left, -0.25])
            .collect();

        let frame = analyze(&samples, 2);

        assert!(
            close(frame.peak[0], 0.5) && close(frame.peak[1], 0.25) && close(frame.rms[1], 0.25),
            "peak {:?}, rms {:?}",
            frame.peak,
            frame.rms
        );
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn waveform_holds_the_channels_one_after_the_other() {
        let samples: Vec<f32> = (0..WINDOW)
            .flat_map(|frame| [frame as f32, -(frame as f32)])
            .collect();

        let frame = analyze(&samples, 2);

        assert_eq!(
            [
                frame.waveform[0],
                frame.waveform[WINDOW - 1],
                frame.waveform[WINDOW],
                frame.waveform[2 * WINDOW - 1]
            ],
            [0.0, (WINDOW - 1) as f32, 0.0, -((WINDOW - 1) as f32)]
        );
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn frames_fewer_than_a_window_are_put_at_its_end_after_silence() {
        let frame = analyze(&[0.5, 0.25], 1);

        assert_eq!(frame.waveform[WINDOW - 3..], [0.0, 0.5, 0.25]);
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn frames_more_than_a_window_give_the_latest_window() {
        let samples: Vec<f32> = (0..WINDOW + 10).map(|frame| frame as f32).collect();

        let frame = analyze(&samples, 1);

        assert_eq!(frame.waveform[0], 10.0);
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn silence_gives_a_frame_of_zeroes() {
        let frame = analyze(&vec![0.0; WINDOW * 2], 2);

        let largest = frame
            .spectrum
            .iter()
            .chain(&frame.bands)
            .chain(&frame.peak)
            .chain(&frame.rms)
            .copied()
            .fold(0.0, f32::max);
        assert_eq!(largest, 0.0);
    }

    // nornheim: SOFT-29/AC7
    #[test]
    fn frame_has_the_sizes_the_contract_gives() {
        let frame = analyze(&vec![0.0; WINDOW * 2], 2);

        assert_eq!(
            (
                frame.waveform.len(),
                frame.spectrum.len(),
                frame.bands.len(),
                frame.peak.len(),
                frame.rms.len()
            ),
            (WINDOW * 2, WINDOW / 2, BANDS, 2, 2)
        );
    }
}
