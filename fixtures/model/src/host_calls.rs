//! The parameters and output of the host-calls fixture, a DSP plugin that
//! exists to exercise the functions a plugin may import from the host.
//!
//! At `prepare` it asks for the asset [`ASSET_NAME`] and logs one line at info
//! level saying whether it got it. In `process` it asks for the same asset
//! again, logs the configured number of lines, and reports what it saw in the
//! first samples of the block it returns:
//!
//! | Sample | Value |
//! | --- | --- |
//! | [`SAMPLE_ASSET_AT_PREPARE`] | The first byte of the asset as read at `prepare`, or -1 when there was none |
//! | [`SAMPLE_ASSET_IN_PROCESS`] | 1 when the asset could be read during `process`, else 0 |
//!
//! The rest of the block passes through.

/// The asset in the fixture's package.
pub const ASSET_NAME: &str = "data.bin";
/// The contents of that asset.
pub const ASSET_CONTENTS: [u8; 4] = [7, 1, 2, 3];

/// Index of the parameter giving how many lines `process` logs per call.
pub const PARAM_LINES: u32 = 0;
/// Index of the parameter giving the length of each of those lines.
pub const PARAM_LINE_LENGTH: u32 = 1;

pub const SAMPLE_ASSET_AT_PREPARE: usize = 0;
pub const SAMPLE_ASSET_IN_PROCESS: usize = 1;

/// The character every logged line in `process` is made of.
pub const LINE_CHARACTER: char = 'x';
