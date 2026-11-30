//! Visualization Host: runs visualizer plugins at display rate and implements
//! the validated GPU interface they draw through.
//!
//! Design: "Visualization Pipeline" in Nornheim Architect.

pub mod analysis;
pub mod bindings;
pub mod gate;
pub mod gpu;
pub mod host;
pub mod scheduler;
pub mod supervisor;
pub mod target;
pub mod visualizer;
