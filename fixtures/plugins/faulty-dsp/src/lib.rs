//! Fixture DSP plugin that misbehaves on request.
//!
//! Its mode parameter selects what `process` does; the modes are defined in
//! `softaux_fixture_model::faulty_dsp`. The mode can be set at `prepare` or
//! changed with a block, so a test can let the plugin run well for a while and
//! then make it fail.

use std::cell::{Cell, RefCell};
use std::hint::black_box;

use bindings::exports::softaux::plugin::dsp::{Guest, Processed, StreamConfig, StreamInfo};
use bindings::softaux::plugin::types::{ParamChange, ParamValue, PluginError};
use softaux_fixture_model::faulty_dsp::{Mode, PARAM_MODE, PARAM_WORK};

const GROWTH_BYTES: usize = 8 * 1024 * 1024;
const ARENA_MARGIN: usize = 4096;

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Good) };
    static WORK: Cell<u32> = const { Cell::new(0) };
    static CHANNELS: Cell<usize> = const { Cell::new(1) };
    static MAX_OUTPUT_FRAMES: Cell<usize> = const { Cell::new(0) };
    static HELD: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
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
        MAX_OUTPUT_FRAMES.set(config.max_output_frames as usize);
        // Before the arena is reserved, so that it is not taken from it.
        HELD.set(Vec::with_capacity(
            config.max_block_frames as usize * config.channels as usize,
        ));
        // Room for the block the host writes, and for a block of one frame
        // more than may be returned, which is made beside it.
        let frame_bytes = config.channels as usize * size_of::<f32>();
        softaux_fixture_support::reserve_block_arena(
            config.max_block_frames as usize * frame_bytes
                + (config.max_output_frames as usize + 1) * frame_bytes
                + ARENA_MARGIN,
        );
        Ok(StreamInfo {
            latency_frames: 0,
            tail_frames: 0,
        })
    }

    fn process(mut samples: Vec<f32>, changes: Vec<ParamChange>) -> Processed {
        for change in &changes {
            apply(change.param, &change.value);
        }

        let channels = CHANNELS.get();
        let frames = samples.len() / channels;
        let mut frames_read = frames;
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
            Mode::ReadTooMany => frames_read += 1,
            Mode::Stall => {
                frames_read = 0;
                samples.clear();
            }
            Mode::TooManyFrames => {
                samples = vec![0.0; (MAX_OUTPUT_FRAMES.get() + 1) * channels];
            }
            Mode::HalfTempo => {
                // The first half of each channel's frames, each twice. They
                // are held aside first, in room set aside when the plugin
                // was prepared, since they are written where the block lies.
                frames_read = frames / 2;
                HELD.with_borrow_mut(|held| {
                    held.clear();
                    for channel in 0..channels {
                        held.extend_from_slice(&samples[channel * frames..][..frames_read]);
                    }
                    for (index, sample) in held.iter().enumerate() {
                        samples[2 * index] = *sample;
                        samples[2 * index + 1] = *sample;
                    }
                });
                samples.truncate(2 * frames_read * channels);
            }
            Mode::Slow => {
                let mut accumulator = 0u32;
                for _ in 0..frames as u64 * u64::from(WORK.get()) {
                    accumulator = black_box(accumulator.wrapping_mul(31).wrapping_add(7));
                }
                black_box(accumulator);
            }
        }
        Processed {
            samples,
            frames_read: frames_read as u32,
        }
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
