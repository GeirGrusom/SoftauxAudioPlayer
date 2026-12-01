//! The parameters and output of the visualizer fixture.
//!
//! A well-behaved frame fills the target with one colour worked out from
//! the audio it was given, so that a test can tell from the pixels that the
//! audio reached the plugin and that the plugin drew.

/// Index of the brightness parameter: a number every colour channel is
/// multiplied by.
pub const PARAM_BRIGHTNESS: u32 = 0;
/// Index of the mode parameter.
pub const PARAM_MODE: u32 = 1;

/// What the fixture does in `frame`: the values of its mode parameter, in
/// the order of the parameter's choices in the manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Draw the colour of the audio.
    Good,
    /// Create a shader module in `frame`, which is allowed only in `init`
    /// and `resize`, and then draw.
    LateShader,
    /// Make a call that is not valid, and then draw.
    InvalidCall,
    /// Abort, which traps.
    Trap,
    /// Never return.
    Hang,
    /// Create a large texture and keep it, every frame.
    Greedy,
    /// Spend a long time before drawing.
    Slow,
}

impl Mode {
    /// The mode a choice index selects. Unknown indices select `Good`.
    pub fn from_choice(choice: u32) -> Self {
        match choice {
            1 => Self::LateShader,
            2 => Self::InvalidCall,
            3 => Self::Trap,
            4 => Self::Hang,
            5 => Self::Greedy,
            6 => Self::Slow,
            _ => Self::Good,
        }
    }

    /// The choice index that selects this mode.
    pub fn choice(self) -> u32 {
        match self {
            Self::Good => 0,
            Self::LateShader => 1,
            Self::InvalidCall => 2,
            Self::Trap => 3,
            Self::Hang => 4,
            Self::Greedy => 5,
            Self::Slow => 6,
        }
    }
}

/// The side, in pixels, of the square texture a greedy frame creates. With
/// four bytes a pixel, each takes 16 MiB of the plugin's GPU memory budget.
pub const GREEDY_TEXTURE_SIDE: u32 = 2048;

/// How many steps of work a slow frame does before it draws: tens of
/// milliseconds, far more than a frame may take and far less than the time
/// after which a plugin is taken to hang.
pub const SLOW_STEPS: u64 = 20_000_000;

/// The colour a well-behaved frame fills the target with: red is the peak
/// of the first channel, green its RMS level, blue the level of the first
/// band, each times the brightness and limited to the range 0 to 1.
pub fn color(peak: f32, rms: f32, band: f32, brightness: f32) -> [f32; 4] {
    let channel = |value: f32| (value * brightness).clamp(0.0, 1.0);
    [channel(peak), channel(rms), channel(band), 1.0]
}

/// The alpha a frame is drawn with after the fixture has been told of this
/// many track changes: a quarter less for each, down to a quarter. It makes
/// `track-changed` show in the pixels.
pub fn alpha_after(track_changes: u32) -> f32 {
    1.0 - 0.25 * track_changes.min(3) as f32
}

/// A colour as the four bytes of a pixel in an 8-bit target.
pub fn pixel(color: [f32; 4]) -> [u8; 4] {
    color.map(|channel| (channel * 255.0).round() as u8)
}
