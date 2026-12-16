//! Library: turns files, folders and playlists into track references, reads
//! tags and cover art through decoder plugins, and loads and saves playlists.
//!
//! Design: "Library Design" and "Indexed Library Design" in Nornheim
//! Architect.
//!
//! Everything that touches the disk runs on the Library's workers and is
//! answered with an event; see [`service::Library`].

pub mod cover;
pub mod database;
pub mod fold;
pub mod folder;
pub mod loudness;
pub mod measure;
pub mod metadata;
pub mod natural;
pub mod playlist;
pub mod reading;
pub mod resolve;
pub mod scan;
pub mod service;
pub mod source;
pub mod sources;
pub mod tags;
pub mod track;

pub use track::TrackRef;
