//! Signals made in code, and the measuring of them.
#![allow(dead_code, reason = "each test file uses its own part of this")]

use std::f64::consts::TAU;

use softaux_loudness::{Measurement, Meter};

pub const RATE: u32 = 48_000;

/// The factor of full scale that is this many decibels.
pub fn factor(decibels: f64) -> f64 {
    10_f64.powf(decibels / 20.0)
}

/// A stretch of a sine of 1 kHz: how long it is in seconds, and its peak
/// in dBFS.
pub type Stretch = (f64, f64);

/// One channel of a sine of 1 kHz at `rate` that goes through these
/// stretches one after another, keeping its phase from one to the next.
pub fn tone(rate: u32, stretches: &[Stretch]) -> Vec<f32> {
    let mut samples = Vec::new();
    for (seconds, level) in stretches {
        let peak = factor(*level);
        let from = samples.len();
        let frames = (seconds * f64::from(rate)).round() as usize;
        samples
            .extend((from..from + frames).map(|frame| {
                (peak * (TAU * 1000.0 * frame as f64 / f64::from(rate)).sin()) as f32
            }));
    }
    samples
}

/// Channels of one length as a decoder gives them: one after another.
pub fn planar(channels: &[Vec<f32>]) -> Vec<f32> {
    channels.concat()
}

/// What audio at `rate`, with one channel's samples after another's,
/// measures when given at once.
pub fn measured(rate: u32, channels: usize, audio: &[f32]) -> Measurement {
    let mut meter = Meter::new(rate, channels);
    meter.push(audio);
    meter.finish()
}

/// The same audio given `frames` frames at a time.
pub fn measured_in_pieces(rate: u32, channels: usize, audio: &[f32], frames: usize) -> Measurement {
    let length = audio.len() / channels;
    let mut meter = Meter::new(rate, channels);
    let mut from = 0;
    while from < length {
        let to = (from + frames).min(length);
        let piece: Vec<f32> = (0..channels)
            .flat_map(|channel| {
                audio[channel * length + from..channel * length + to]
                    .iter()
                    .copied()
            })
            .collect();
        meter.push(&piece);
        from = to;
    }
    meter.finish()
}

/// The loudness of a sine of 1 kHz in both of two channels, through these
/// stretches. Panics when it has none.
pub fn stereo_loudness(rate: u32, stretches: &[Stretch]) -> f64 {
    let channel = tone(rate, stretches);
    measured(rate, 2, &planar(&[channel.clone(), channel]))
        .loudness
        .expect("the tone has a loudness")
}

/// A signal that wanders like music does: a tone whose level swells and
/// falls over `span` decibels below `loudest`, at several paces at once.
pub fn wandering(seconds: f64, loudest: f64, span: f64) -> Vec<f32> {
    let frames = (seconds * f64::from(RATE)) as usize;
    (0..frames)
        .map(|frame| {
            let time = frame as f64 / f64::from(RATE);
            let swell = 0.5
                + 0.25 * (TAU * time / 7.3).sin()
                + 0.15 * (TAU * time / 1.9).sin()
                + 0.10 * (TAU * time / 31.0).sin();
            let level = loudest - span * (1.0 - swell);
            (factor(level) * (TAU * 440.0 * time).sin()) as f32
        })
        .collect()
}
