//! Real-time scheduling for threads that produce audio.
//!
//! The render thread has to keep ahead of the device. On a desktop the way to
//! get real-time scheduling without special privileges is to ask for it: on
//! Linux from RealtimeKit over D-Bus, on other systems from the operating
//! system's own audio scheduling classes. When that is refused the thread
//! carries on at normal priority, and the caller is told so.

use audio_thread_priority::{RtPriorityHandle, promote_current_thread_to_real_time};

/// The scheduling a thread ended up with.
pub enum AudioPriority {
    /// The thread runs with real-time scheduling for as long as this value is
    /// kept.
    RealTime(RtPriorityHandle),
    /// The request was refused; the thread runs at normal priority.
    Normal { reason: String },
}

impl AudioPriority {
    pub fn is_real_time(&self) -> bool {
        matches!(self, Self::RealTime(_))
    }
}

/// Asks for real-time scheduling for the calling thread, which processes
/// blocks of `block_frames` frames at `sample_rate`.
pub fn promote_current_thread(block_frames: u32, sample_rate: u32) -> AudioPriority {
    match promote_current_thread_to_real_time(block_frames, sample_rate) {
        Ok(handle) => AudioPriority::RealTime(handle),
        Err(error) => AudioPriority::Normal {
            reason: error.to_string(),
        },
    }
}
