//! SXTONE: a made-up format whose "decoder" synthesizes its audio, standing in
//! for formats such as MIDI files and tracker modules.
//!
//! ```text
//! magic     8 bytes  "SXTONE1\n"
//! subsongs  u8
//!   per subsong:  period in frames at 48 kHz  u32
//!                 amplitude                   f32
//! ```
//!
//! A subsong is an endless triangle wave. It has no length and cannot seek.
//! The wave is computed with integers so that every platform gets the same
//! samples.

pub const MAGIC: &[u8; 8] = b"SXTONE1\n";
pub const EXTENSION: &str = "sxtone";
/// The rate `Subsong::period_at_48k` is expressed at.
pub const REFERENCE_RATE: u32 = 48_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Subsong {
    /// Length of one cycle in frames at 48 kHz. At another output rate the
    /// cycle is scaled so that the pitch is the same.
    pub period_at_48k: u32,
    pub amplitude: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    NotSxtone,
    Truncated,
    Invalid(&'static str),
}

pub fn parse(bytes: &[u8]) -> Result<Vec<Subsong>, ParseError> {
    if bytes.len() < MAGIC.len() {
        return if MAGIC.starts_with(bytes) {
            Err(ParseError::Truncated)
        } else {
            Err(ParseError::NotSxtone)
        };
    }
    if &bytes[..MAGIC.len()] != MAGIC {
        return Err(ParseError::NotSxtone);
    }
    let count = usize::from(*bytes.get(MAGIC.len()).ok_or(ParseError::Truncated)?);
    if count == 0 {
        return Err(ParseError::Invalid("no subsongs"));
    }
    let body = &bytes[MAGIC.len() + 1..];
    if body.len() < count * 8 {
        return Err(ParseError::Truncated);
    }
    body.as_chunks::<8>()
        .0
        .iter()
        .take(count)
        .map(|entry| {
            let [p0, p1, p2, p3, a0, a1, a2, a3] = *entry;
            let period_at_48k = u32::from_le_bytes([p0, p1, p2, p3]);
            let amplitude = f32::from_le_bytes([a0, a1, a2, a3]);
            if period_at_48k < 2 {
                return Err(ParseError::Invalid("period shorter than two frames"));
            }
            Ok(Subsong {
                period_at_48k,
                amplitude,
            })
        })
        .collect()
}

pub fn write_file(subsongs: &[Subsong]) -> Vec<u8> {
    let mut file = MAGIC.to_vec();
    file.push(subsongs.len() as u8);
    for subsong in subsongs {
        file.extend_from_slice(&subsong.period_at_48k.to_le_bytes());
        file.extend_from_slice(&subsong.amplitude.to_le_bytes());
    }
    file
}

/// The sample of `subsong` at `frame` when rendered at `sample_rate`.
///
/// One cycle rises from -amplitude to +amplitude over its first half and
/// falls back over its second.
pub fn sample(subsong: Subsong, sample_rate: u32, frame: u64) -> f32 {
    // Cycle length at this rate, in frames, kept even so the peak falls on a frame.
    let period = (u64::from(subsong.period_at_48k) * u64::from(sample_rate)
        / u64::from(REFERENCE_RATE))
    .max(2)
        & !1;
    let half = period / 2;
    let position = frame % period;
    let rising = if position < half {
        position
    } else {
        period - position
    };
    // rising runs from 0 to half; map it onto -1..=1.
    let unit = (2 * rising) as f32 / half as f32 - 1.0;
    unit * subsong.amplitude
}

/// `frames` frames starting at `first_frame`, for `channels` identical
/// channels, laid out channel after channel as decoders return them.
pub fn render(
    subsong: Subsong,
    sample_rate: u32,
    channels: u32,
    first_frame: u64,
    frames: usize,
) -> Vec<f32> {
    let one_channel: Vec<f32> = (0..frames as u64)
        .map(|offset| sample(subsong, sample_rate, first_frame + offset))
        .collect();
    one_channel.repeat(channels as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TONE: Subsong = Subsong {
        period_at_48k: 8,
        amplitude: 0.5,
    };

    // nornheim: SOFT-5/AC2
    #[test]
    fn file_written_by_write_file_parses_to_the_same_subsongs() {
        let other = Subsong {
            period_at_48k: 100,
            amplitude: 0.25,
        };

        assert_eq!(parse(&write_file(&[TONE, other])), Ok(vec![TONE, other]));
    }

    // nornheim: SOFT-5/AC2
    #[test]
    fn bytes_with_another_magic_are_reported_as_not_sxtone() {
        assert_eq!(parse(b"SXPCM1\n\0...."), Err(ParseError::NotSxtone));
    }

    // nornheim: SOFT-5/AC2
    #[test]
    fn file_listing_more_subsongs_than_it_holds_is_reported_as_truncated() {
        let mut file = write_file(&[TONE]);
        file[MAGIC.len()] = 2;

        assert_eq!(parse(&file), Err(ParseError::Truncated));
    }

    // nornheim: SOFT-5/AC2
    #[test]
    fn one_cycle_at_the_reference_rate_is_a_triangle_between_the_amplitudes() {
        let cycle: Vec<f32> = (0..8).map(|frame| sample(TONE, 48_000, frame)).collect();

        assert_eq!(cycle, [-0.5, -0.25, 0.0, 0.25, 0.5, 0.25, 0.0, -0.25]);
    }

    // nornheim: SOFT-5/AC2
    #[test]
    fn cycle_at_twice_the_reference_rate_is_twice_as_many_frames() {
        assert_eq!(sample(TONE, 96_000, 16), sample(TONE, 96_000, 0));
    }

    // nornheim: SOFT-5/AC2
    #[test]
    fn render_of_two_channels_repeats_the_channel() {
        assert_eq!(
            render(TONE, 48_000, 2, 0, 3),
            [-0.5, -0.25, 0.0, -0.5, -0.25, 0.0]
        );
    }
}
