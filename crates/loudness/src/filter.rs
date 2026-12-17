//! The two filters audio is passed through before its loudness is measured,
//! so that the measure follows the ear ("K-weighting"): one raises what is
//! above about 1.5 kHz by 4 dB, as a head does to sound that reaches it, and
//! one removes what is below about 40 Hz.
//!
//! ITU-R BS.1770 gives the filters as coefficients for 48 kHz only. For any
//! other rate they are worked out here from the filters' shapes: the pitch,
//! gain and sharpness that give the standard's coefficients at 48 kHz.

use std::f64::consts::PI;

/// A filter of the second order: three coefficients for what comes in and
/// two for what went out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coefficients {
    pub b: [f64; 3],
    pub a: [f64; 2],
}

/// The filter that raises the high pitches, for a sample rate.
pub fn shelf(rate: u32) -> Coefficients {
    let pitch = 1_681.974_450_955_533;
    let gain_db = 3.999_843_853_973_347;
    let sharpness = 0.707_175_236_955_419_6;
    let k = (PI * pitch / f64::from(rate)).tan();
    let high = 10_f64.powf(gain_db / 20.0);
    let band = high.powf(0.499_666_774_154_541_6);
    let a0 = 1.0 + k / sharpness + k * k;
    Coefficients {
        b: [
            (high + band * k / sharpness + k * k) / a0,
            2.0 * (k * k - high) / a0,
            (high - band * k / sharpness + k * k) / a0,
        ],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / sharpness + k * k) / a0],
    }
}

/// The filter that removes the low pitches, for a sample rate.
pub fn high_pass(rate: u32) -> Coefficients {
    let pitch = 38.135_470_876_024_44;
    let sharpness = 0.500_327_037_323_877_3;
    let k = (PI * pitch / f64::from(rate)).tan();
    let a0 = 1.0 + k / sharpness + k * k;
    Coefficients {
        b: [1.0, -2.0, 1.0],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / sharpness + k * k) / a0],
    }
}

/// One channel's filter, with what it remembers of the audio so far.
#[derive(Debug, Clone)]
pub struct Filter {
    coefficients: Coefficients,
    held: [f64; 2],
}

impl Filter {
    pub fn new(coefficients: Coefficients) -> Self {
        Self {
            coefficients,
            held: [0.0; 2],
        }
    }

    /// What the filter makes of the next sample.
    pub fn next(&mut self, sample: f64) -> f64 {
        let Coefficients { b, a } = self.coefficients;
        let out = b[0] * sample + self.held[0];
        self.held[0] = b[1] * sample - a[0] * out + self.held[1];
        self.held[1] = b[2] * sample - a[1] * out;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The furthest any coefficient is from the one expected.
    fn furthest(actual: Coefficients, b: [f64; 3], a: [f64; 2]) -> f64 {
        actual
            .b
            .iter()
            .zip(b)
            .chain(actual.a.iter().zip(a))
            .map(|(actual, expected)| (actual - expected).abs())
            .fold(0.0, f64::max)
    }

    // nornheim: SOFT-104
    #[test]
    fn shelf_at_48_khz_has_the_coefficients_the_standard_gives() {
        let off = furthest(
            shelf(48_000),
            [
                1.535_124_859_586_97,
                -2.691_696_189_406_38,
                1.198_392_810_852_85,
            ],
            [-1.690_659_293_182_41, 0.732_480_774_215_85],
        );

        assert!(off < 1e-9, "a coefficient is {off} off");
    }

    // nornheim: SOFT-104
    #[test]
    fn high_pass_at_48_khz_has_the_coefficients_the_standard_gives() {
        let off = furthest(
            high_pass(48_000),
            [1.0, -2.0, 1.0],
            [-1.990_047_454_833_98, 0.990_072_250_366_21],
        );

        assert!(off < 1e-9, "a coefficient is {off} off");
    }
}
