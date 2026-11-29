//! Audio output devices.
//!
//! The interface the Audio Engine opens an output stream through, and its
//! implementation per operating system. On Linux that is PipeWire, with ALSA as
//! the fallback. The interface is defined together with its first
//! implementation in the audio output story (SOFT-12).
