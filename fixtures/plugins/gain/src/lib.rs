//! Fixture DSP plugin: a gain with a fixed latency and a tail.
//!
//! Its behaviour is defined by `softaux_fixture_model::gain`, which the tests
//! use to compute the output it must produce.
//!
//! Parameter 0 is the gain, a number. `save-state` returns the delay lines, so
//! that a fresh instance given that state continues with the same output.
//!
//! An instance is prepared once. The block arena is sized by the first
//! `prepare`; the host creates a new instance for a new output format.

use std::cell::RefCell;

use bindings::exports::softaux::plugin::dsp::{Guest, Processed, StreamConfig, StreamInfo};
use bindings::softaux::plugin::types::{ParamChange, ParamValue, PluginError};
use softaux_fixture_model::gain::{Channel, LATENCY_FRAMES, TAIL_FRAMES};

/// Parameter changes per block the arena is sized for. The Rust bindings copy
/// the list, so each change is held twice.
const MAX_CHANGES_PER_BLOCK: usize = 64;
const CHANGE_BYTES: usize = 16;
const ARENA_MARGIN: usize = 1024;

struct State {
    gain: f32,
    channels: Vec<Channel>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn gain_of(value: &ParamValue) -> Option<f32> {
    match value {
        ParamValue::Number(gain) => Some(*gain),
        _ => None,
    }
}

struct Plugin;

impl Guest for Plugin {
    fn prepare(config: StreamConfig, params: Vec<ParamValue>) -> Result<StreamInfo, PluginError> {
        let gain = params
            .first()
            .and_then(gain_of)
            .ok_or_else(|| PluginError::Failed("parameter 0 must be a number".into()))?;
        if config.channels == 0 {
            return Err(PluginError::Unsupported("no channels".into()));
        }

        let channels = (0..config.channels).map(|_| Channel::new()).collect();
        STATE.set(Some(State { gain, channels }));

        let block_bytes =
            config.max_block_frames as usize * config.channels as usize * size_of::<f32>();
        softaux_fixture_support::reserve_block_arena(
            block_bytes + 2 * MAX_CHANGES_PER_BLOCK * CHANGE_BYTES + ARENA_MARGIN,
        );

        Ok(StreamInfo {
            latency_frames: LATENCY_FRAMES as u32,
            tail_frames: TAIL_FRAMES as u32,
        })
    }

    fn process(mut samples: Vec<f32>, changes: Vec<ParamChange>) -> Processed {
        let frames = STATE.with_borrow_mut(|state| {
            let Some(state) = state else { return 0 };
            let frames = samples.len() / state.channels.len();
            let gain_at_start = state.gain;

            for (index, channel) in state.channels.iter_mut().enumerate() {
                let block = &mut samples[index * frames..][..frames];
                let mut gain = gain_at_start;
                let mut pending = changes.iter().peekable();
                for (frame, sample) in block.iter_mut().enumerate() {
                    while let Some(change) =
                        pending.next_if(|change| change.offset as usize <= frame)
                    {
                        if change.param == 0 {
                            gain = gain_of(&change.value).unwrap_or(gain);
                        }
                    }
                    *sample = channel.step(*sample, gain);
                }
            }

            // The gain in force after the block is the last one any change set.
            state.gain = changes
                .iter()
                .filter(|change| change.param == 0)
                .filter_map(|change| gain_of(&change.value))
                .next_back()
                .unwrap_or(gain_at_start);
            frames
        });
        // The block the host wrote into the arena is returned in place.
        Processed {
            samples,
            frames_read: frames as u32,
        }
    }

    fn reset() {
        STATE.with_borrow_mut(|state| {
            for channel in state.iter_mut().flat_map(|state| &mut state.channels) {
                channel.reset();
            }
        });
    }

    fn save_state() -> Vec<u8> {
        STATE.with_borrow(|state| {
            state
                .iter()
                .flat_map(|state| &state.channels)
                .flat_map(Channel::to_bytes)
                .collect()
        })
    }

    fn load_state(bytes: Vec<u8>) -> Result<(), PluginError> {
        STATE.with_borrow_mut(|state| {
            let state = state
                .as_mut()
                .ok_or_else(|| PluginError::Failed("not prepared".into()))?;
            let restored: Option<Vec<Channel>> = bytes
                .chunks(Channel::BYTES)
                .map(Channel::from_bytes)
                .collect();
            match restored {
                Some(channels) if channels.len() == state.channels.len() => {
                    state.channels = channels;
                    Ok(())
                }
                _ => Err(PluginError::BadState(
                    "not a state of this plugin at this channel count".into(),
                )),
            }
        })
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
