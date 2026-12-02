//! What the test fixture plugins read and what they are expected to produce.
//!
//! The fixture plugins use this crate to do their work, and the player's tests
//! use it to write input files and to compute the output a fixture must give.
//! Everything here is integer arithmetic or exactly representable floating
//! point, so a fixture compiled to WebAssembly and a test compiled natively
//! arrive at the same bits.

pub mod faulty_decoder;
pub mod faulty_dsp;
pub mod faulty_stretcher;
pub mod gain;
pub mod host_calls;
pub mod rate;
pub mod stretcher;
pub mod sxpcm;
pub mod sxtone;
pub mod visualizer;
