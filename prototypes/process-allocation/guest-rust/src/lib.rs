//! Prototype DSP plugin: a gain, with a block arena behind the global allocator.
//!
//! The question this answers is whether `process` can be called through the
//! Component Model without the guest touching a general-purpose allocator.
//! See ../README.md.

mod arena;

use std::sync::atomic::{AtomicU32, Ordering};

use exports::softaux::plugin::dsp::{Guest, StreamConfig, StreamInfo};
use softaux::plugin::types::{ParamChange, ParamValue, PluginError};

wit_bindgen::generate!({
    path: "../../../wit",
    world: "dsp-plugin",
});

/// Bytes reserved per parameter change the host may send with one block.
const CHANGE_BYTES: usize = 16;
/// Parameter changes per block the arena is sized for.
const MAX_CHANGES_PER_BLOCK: usize = 64;
/// Headroom for alignment padding and small scratch allocations.
const ARENA_MARGIN: usize = 1024;

/// The linear gain, stored as the bits of an `f32`.
static GAIN: AtomicU32 = AtomicU32::new(0);

struct Gain;

fn gain_of(value: &ParamValue) -> Option<f32> {
    match value {
        ParamValue::Number(gain) => Some(*gain),
        _ => None,
    }
}

impl Guest for Gain {
    fn prepare(config: StreamConfig, params: Vec<ParamValue>) -> Result<StreamInfo, PluginError> {
        let gain = params
            .first()
            .and_then(gain_of)
            .ok_or_else(|| PluginError::Failed("parameter 0 must be a number".into()))?;
        GAIN.store(gain.to_bits(), Ordering::Relaxed);

        let block_bytes =
            config.max_block_frames as usize * config.channels as usize * size_of::<f32>();
        if cfg!(not(feature = "no-arena")) {
            arena::reserve(block_bytes + MAX_CHANGES_PER_BLOCK * CHANGE_BYTES + ARENA_MARGIN);
        }

        Ok(StreamInfo {
            latency_frames: 0,
            tail_frames: 0,
        })
    }

    fn process(mut samples: Vec<f32>, changes: Vec<ParamChange>) -> Vec<f32> {
        // A change applies from the start of the block; sample-accurate
        // offsets are not what this prototype measures.
        for change in &changes {
            if change.param == 0
                && let Some(gain) = gain_of(&change.value)
            {
                GAIN.store(gain.to_bits(), Ordering::Relaxed);
            }
        }

        let gain = f32::from_bits(GAIN.load(Ordering::Relaxed));
        for sample in &mut samples {
            *sample *= gain;
        }
        // The block the host wrote into the arena is returned in place.
        samples
    }

    fn reset() {}

    /// Prototype only: reports the allocator's counters instead of plugin state.
    fn save_state() -> Vec<u8> {
        let counters = arena::counters();
        counters.iter().flat_map(|c| c.to_le_bytes()).collect()
    }

    fn load_state(_state: Vec<u8>) -> Result<(), PluginError> {
        Ok(())
    }
}

export!(Gain);
