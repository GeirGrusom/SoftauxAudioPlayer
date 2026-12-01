//! The operating system layers of the player, behind platform-neutral interfaces.
//!
//! Everything that differs between Linux, Windows and macOS lives in this crate.
//! The other crates use only the platform-neutral items exported here and never
//! name an operating system API themselves. Continuous integration compiles the
//! whole workspace for Windows and macOS, so a Linux-only API used anywhere else
//! fails the build.
//!
//! Linux is the first platform implemented. Each layer has one module here with
//! a private module per operating system beneath it.

pub mod audio_device;
pub mod desktop_entry;
pub mod directories;
pub mod media_integration;
pub mod single_instance;
pub mod thread_priority;
