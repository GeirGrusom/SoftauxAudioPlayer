//! Fixture DSP plugin: an effect that changes how fast audio plays, by
//! repeating frames or leaving them out.
//!
//! Its behaviour is defined by `softaux_fixture_model::rate`, which the tests
//! use to work out the output it must produce. Parameter 0 is the tempo, a
//! number; a change of it holds from the block it comes with.

use std::cell::RefCell;

use bindings::exports::softaux::plugin::dsp::{Guest, Processed, StreamConfig, StreamInfo};
use bindings::softaux::plugin::types::{ParamChange, ParamValue, PluginError};
use softaux_fixture_model::rate::{PARAM_TEMPO, Rate};

/// Parameter changes per block the arena is sized for. The Rust bindings copy
/// the list, so each change is held twice.
const MAX_CHANGES_PER_BLOCK: usize = 64;
const CHANGE_BYTES: usize = 16;
const ARENA_MARGIN: usize = 1024;

struct State {
    rate: Rate,
    tempo: f64,
    channels: usize,
    /// The most frames a call may return.
    room: usize,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn tempo_of(value: &ParamValue) -> Option<f64> {
    match value {
        ParamValue::Number(tempo) if *tempo > 0.0 => Some(f64::from(*tempo)),
        _ => None,
    }
}

struct Plugin;

impl Guest for Plugin {
    fn prepare(config: StreamConfig, params: Vec<ParamValue>) -> Result<StreamInfo, PluginError> {
        let tempo = params
            .first()
            .and_then(tempo_of)
            .ok_or_else(|| PluginError::Failed("parameter 0 must be a number above 0".into()))?;
        if config.channels == 0 {
            return Err(PluginError::Unsupported("no channels".into()));
        }
        STATE.set(Some(State {
            rate: Rate::new(),
            tempo,
            channels: config.channels as usize,
            room: config.max_output_frames as usize,
        }));

        // Room for the block the host writes and for the block returned,
        // which is made beside it with room for the most there can be. The
        // bindings hand back a block exactly as long as what it holds, so
        // one that is not full is copied to a third place.
        let frame_bytes = config.channels as usize * size_of::<f32>();
        softaux_fixture_support::reserve_block_arena(
            (config.max_block_frames as usize + 2 * config.max_output_frames as usize)
                * frame_bytes
                + 2 * MAX_CHANGES_PER_BLOCK * CHANGE_BYTES
                + ARENA_MARGIN,
        );
        Ok(StreamInfo {
            latency_frames: 0,
            tail_frames: 0,
        })
    }

    fn process(samples: Vec<f32>, changes: Vec<ParamChange>) -> Processed {
        STATE.with_borrow_mut(|state| {
            let Some(state) = state else {
                return Processed {
                    samples: Vec::new(),
                    frames_read: 0,
                };
            };
            for change in changes.iter().filter(|change| change.param == PARAM_TEMPO) {
                state.tempo = tempo_of(&change.value).unwrap_or(state.tempo);
            }
            // From the arena, like the block itself.
            let mut made = Vec::with_capacity(state.room * state.channels);
            let read =
                state
                    .rate
                    .process(&samples, state.channels, state.tempo, state.room, &mut made);
            Processed {
                samples: made,
                frames_read: read as u32,
            }
        })
    }

    fn reset() {
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.rate.reset();
            }
        });
    }

    fn save_state() -> Vec<u8> {
        Vec::new()
    }

    fn load_state(_state: Vec<u8>) -> Result<(), PluginError> {
        Ok(())
    }
}

/// The bindings `wit-bindgen` generates for this plugin's world.
mod bindings {
    #![allow(
        unsafe_code,
        clippy::undocumented_unsafe_blocks,
        clippy::missing_safety_doc,
        reason = "generated code that crosses the component boundary, where values are passed as raw pointers and lengths"
    )]

    wit_bindgen::generate!({
    path: "../../../wit",
    world: "dsp-plugin",
    });

    use super::Plugin;

    export!(Plugin);
}
