//! Audio Engine: drives decoder plugins, converts to the pipeline format, runs
//! the DSP chain on a render thread ahead of the device, and delivers audio to
//! the output device.
//!
//! Design: "Audio Pipeline and Threading" in Nornheim Architect.

pub mod attribution;
pub mod chain;
pub mod convert;
pub mod decode;
pub mod engine;
pub mod output;
pub mod output_device;
pub mod render;
pub mod stretch;
pub mod tap;
