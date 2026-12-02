//! Plugin Host: embeds Wasmtime, discovers, validates and compiles plugin
//! packages, and runs decoder, DSP, visualizer and stretcher plugins in a sandbox with
//! memory and time limits.
//!
//! Design: "Plugin System Design" in Nornheim Architect.

pub mod bindings;
pub mod catalog;
pub mod compile;
pub mod component;
pub mod decoder;
pub mod decoder_registry;
pub mod decoders;
pub mod diagnostics;
pub mod dsp;
pub mod engine;
pub mod host_state;
pub mod io;
pub mod layout;
pub mod manifest;
mod native_code;
pub mod package;
pub mod params;
pub mod presets;
pub mod sandbox;
pub mod stretcher;
