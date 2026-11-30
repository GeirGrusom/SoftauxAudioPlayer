//! Library: turns files, folders and playlists into track references, reads
//! tags and cover art through decoder plugins, and loads and saves playlists.
//!
//! Design: "Library Design" in Nornheim Architect.
//!
//! Everything that touches the disk runs on the Library's workers and is
//! answered with an event; see [`service::Library`].

pub mod folder;
pub mod natural;
pub mod resolve;
pub mod service;
pub mod sources;
pub mod track;

pub use track::TrackRef;
