//! Plugin Host: embeds Wasmtime, discovers, validates and compiles plugin
//! packages, and runs decoder, DSP and visualizer plugins in a sandbox with
//! memory and time limits.
//!
//! Design: "Plugin System Design" in Nornheim Architect.

pub mod bindings;
pub mod catalog;
pub mod component;
pub mod manifest;
pub mod package;
