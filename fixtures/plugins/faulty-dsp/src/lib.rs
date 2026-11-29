//! Fixture DSP plugin that misbehaves on request.
//!
//! Its mode parameter selects what `process` does; the modes are defined in
//! `softaux_fixture_model::faulty_dsp`. The mode can be set at `prepare` or
//! changed with a block, so a test can let the plugin run well for a while and
//! then make it fail.

use std::cell::Cell;
use std::hint::black_box;

use bindings::exports::softaux::plugin::dsp::{Guest, StreamConfig, StreamInfo};
use bindings::softaux::plugin::types::{ParamChange, ParamValue, PluginError};
use softaux_fixture_model::faulty_dsp::{Mode, PARAM_MODE, PARAM_WORK};

const GROWTH_BYTES: usize = 8 * 1024 * 1024;
const ARENA_MARGIN: usize = 4096;

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Good) };
    static WORK: Cell<u32> = const { Cell::new(0) };
    static CHANNELS: Cell<usize> = const { Cell::new(1) };
}

fn apply(param: u32, value: &ParamValue) {
    match (param, value) {
        (PARAM_MODE, ParamValue::Choice(choice)) => MODE.set(Mode::from_choice(*choice)),
        (PARAM_WORK, ParamValue::Integer(work)) => WORK.set((*work).max(0) as u32),
        _ => {}
    }
}

struct Plugin;

impl Guest for Plugin {
    fn prepare(config: StreamConfig, params: Vec<ParamValue>) -> Result<StreamInfo, PluginError> {
        for (index, value) in params.iter().enumerate() {
            apply(index as u32, value);
        }
        CHANNELS.set(config.channels.max(1) as usize);
        let block_bytes =
            config.max_block_frames as usize * config.channels as usize * size_of::<f32>();
        softaux_fixture_support::reserve_block_arena(block_bytes + ARENA_MARGIN);
        Ok(StreamInfo {
            latency_frames: 0,
            tail_frames: 0,
        })
    }

    fn process(mut samples: Vec<f32>, changes: Vec<ParamChange>) -> Vec<f32> {
        for change in &changes {
            apply(change.param, &change.value);
        }

        match MODE.get() {
            Mode::Good => {}
            Mode::Trap => std::process::abort(),
            Mode::Hang => loop {
                std::hint::spin_loop();
            },
            Mode::GrowMemory => {
                let large = vec![1u8; GROWTH_BYTES];
                black_box(&large);
            }
            Mode::NonFinite => samples.fill(f32::NAN),
            Mode::WrongLength => {
                samples.pop();
            }
            Mode::Slow => {
                let frames = samples.len() / CHANNELS.get();
                let mut accumulator = 0u32;
                for _ in 0..frames as u64 * u64::from(WORK.get()) {
                    accumulator = black_box(accumulator.wrapping_mul(31).wrapping_add(7));
                }
                black_box(accumulator);
            }
        }
        samples
    }

    fn reset() {}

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
