//! The parameters of the faulty stretcher fixture.

/// Index of the mode parameter.
pub const PARAM_MODE: u32 = 0;
/// Index of the parameter giving the work per frame in `Mode::Slow`.
pub const PARAM_WORK: u32 = 1;
/// Index of the parameter giving the frames of input the fixture takes
/// before it does what its mode says. Until then it behaves as in
/// `Mode::Good`.
pub const PARAM_GOOD_FRAMES: u32 = 2;

/// How many times its input `Mode::TooManyFrames` returns.
pub const TOO_MANY_TIMES: usize = 64;

/// How far beyond the input given the position of `Mode::PositionBeyond` is.
pub const BEYOND_BY: f64 = 1000.0;

/// What the fixture's `process` does: the values of its mode parameter, in
/// the order of the parameter's choices in the manifest. In every mode that
/// returns, the block is stretched as the stretcher fixture stretches it,
/// holding nothing back (see [`crate::stretcher`]), unless the mode says
/// otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Stretch the block.
    Good = 0,
    /// Abort, which traps.
    Trap = 1,
    /// Never return.
    Hang = 2,
    /// Return a block one sample short, which is not whole frames for more
    /// than one channel.
    PartFrame = 3,
    /// Return the stretched block [`TOO_MANY_TIMES`] times over.
    TooManyFrames = 4,
    /// Give 0 as the position.
    PositionBackwards = 5,
    /// Give a position [`BEYOND_BY`] frames beyond the input given.
    PositionBeyond = 6,
    /// Return a block of NaN.
    NonFinite = 7,
    /// Spend the configured work per frame before returning.
    Slow = 8,
    /// Report an error.
    Error = 9,
}

impl Mode {
    /// The mode a choice index selects. Unknown indices select `Good`.
    pub fn from_choice(choice: u32) -> Self {
        match choice {
            1 => Self::Trap,
            2 => Self::Hang,
            3 => Self::PartFrame,
            4 => Self::TooManyFrames,
            5 => Self::PositionBackwards,
            6 => Self::PositionBeyond,
            7 => Self::NonFinite,
            8 => Self::Slow,
            9 => Self::Error,
            _ => Self::Good,
        }
    }

    /// The choice index that selects this mode.
    pub fn choice(self) -> u32 {
        self as u32
    }
}

/// What the fixture reports in `Mode::Error`.
pub const ERROR_TEXT: &str = "asked to fail";
