//! Playback Core: the single owner of the player's state. Transport, the
//! queue, plugin configuration, settings and their persistence.
//!
//! Design: "Playback Core Design" in Nornheim Architect.
//!
//! The core is a state machine that handles one message at a time on the
//! control thread: a command, a report from the engine, or the result of work
//! done elsewhere. It reaches the Audio Engine and the Library through the
//! ports in [`ports`], which is what lets it be tested without either.

pub mod control;
pub mod core;
pub mod media;
#[cfg(test)]
mod music_folder_tests;
pub mod persist;
#[cfg(test)]
mod plugin_tests;
pub mod ports;
#[cfg(test)]
mod queue_tests;
pub mod replay_gain;
#[cfg(test)]
mod saving_tests;
pub mod state;
#[cfg(test)]
mod testing;
