//! The parameters of the faulty DSP fixture.

/// Index of the mode parameter.
pub const PARAM_MODE: u32 = 0;
/// Index of the parameter giving the work per frame in `Mode::Slow`.
pub const PARAM_WORK: u32 = 1;

/// What the fixture's `process` does: the values of its mode parameter, in the
/// order of the parameter's choices in the manifest. In every mode that
/// returns, the samples pass through unchanged unless the mode says otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Pass the block through.
    Good = 0,
    /// Abort, which traps.
    Trap = 1,
    /// Never return.
    Hang = 2,
    /// Allocate far more than the block arena holds, which grows memory.
    GrowMemory = 3,
    /// Return a block of NaN.
    NonFinite = 4,
    /// Return a block one sample short, and say that all of it was read.
    WrongLength = 5,
    /// Spend the configured work per frame before returning.
    Slow = 6,
    /// Say that one frame more was read than the block holds.
    ReadTooMany = 7,
    /// Return one frame more than the most that may be returned.
    TooManyFrames = 8,
    /// Read the first half of the block's frames, rounded down, and return
    /// each of them twice: the audio at half the tempo.
    HalfTempo = 9,
    /// Read nothing and return nothing, whatever is given.
    Stall = 10,
}

impl Mode {
    /// The mode a choice index selects. Unknown indices select `Good`.
    pub fn from_choice(choice: u32) -> Self {
        match choice {
            1 => Self::Trap,
            2 => Self::Hang,
            3 => Self::GrowMemory,
            4 => Self::NonFinite,
            5 => Self::WrongLength,
            6 => Self::Slow,
            7 => Self::ReadTooMany,
            8 => Self::TooManyFrames,
            9 => Self::HalfTempo,
            10 => Self::Stall,
            _ => Self::Good,
        }
    }

    /// The choice index that selects this mode.
    pub fn choice(self) -> u32 {
        self as u32
    }
}

/// What `Mode::HalfTempo` makes of a block of `channels` channels, laid out
/// channel after channel: the frames it reads, and what it returns.
pub fn half_tempo(samples: &[f32], channels: usize) -> (usize, Vec<f32>) {
    let frames = samples.len() / channels;
    let read = frames / 2;
    let returned = (0..channels)
        .flat_map(|channel| {
            samples[channel * frames..][..read]
                .iter()
                .flat_map(|sample| [*sample, *sample])
        })
        .collect();
    (read, returned)
}
