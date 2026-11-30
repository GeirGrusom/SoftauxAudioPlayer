//! Visualization Host: runs visualizer plugins at display rate and implements
//! the validated GPU interface they draw through.
//!
//! Design: "Visualization Pipeline" in Nornheim Architect.

pub mod bindings;
pub mod gpu;
pub mod supervisor;
pub mod visualizer;
