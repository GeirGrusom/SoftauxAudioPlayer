//! The parameters and output of the faulty decoder fixture.
//!
//! The fixture claims files with the extension `sxfault` and ignores their
//! contents. A well-behaved run is one second of `SAMPLE` at the output rate
//! and channel count.

pub const EXTENSION: &str = "sxfault";

/// The value of every sample the fixture produces.
pub const SAMPLE: f32 = 0.25;

/// Index of the mode parameter.
pub const PARAM_MODE: u32 = 0;
/// Index of the parameter giving the work per frame in `Mode::Slow`.
pub const PARAM_WORK: u32 = 1;
/// Index of the parameter giving how many frames are decoded correctly before
/// a mid-track fault.
pub const PARAM_GOOD_FRAMES: u32 = 2;

/// What goes wrong: the values of the fixture's mode parameter, in the order
/// of the parameter's choices in the manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Decode the whole second.
    Good = 0,
    /// `open` returns an error.
    OpenFails = 1,
    /// `decode` returns an error after the good frames.
    ErrorMidTrack = 2,
    /// `decode` aborts, which traps, after the good frames.
    TrapMidTrack = 3,
    /// `decode` returns a block whose length is not a whole number of frames.
    MalformedBlock = 4,
    /// `decode` never returns, after the good frames.
    Hang = 5,
    /// `decode` spends the configured work per frame before returning.
    Slow = 6,
    /// `decode` returns one frame more than it was asked for.
    TooManyFrames = 7,
    /// `decode` returns blocks of NaN after the good frames.
    NonFinite = 8,
}

impl Mode {
    /// The mode a choice index selects. Unknown indices select `Good`.
    pub fn from_choice(choice: u32) -> Self {
        match choice {
            1 => Self::OpenFails,
            2 => Self::ErrorMidTrack,
            3 => Self::TrapMidTrack,
            4 => Self::MalformedBlock,
            5 => Self::Hang,
            6 => Self::Slow,
            7 => Self::TooManyFrames,
            8 => Self::NonFinite,
            _ => Self::Good,
        }
    }

    /// The choice index that selects this mode.
    pub fn choice(self) -> u32 {
        self as u32
    }
}
