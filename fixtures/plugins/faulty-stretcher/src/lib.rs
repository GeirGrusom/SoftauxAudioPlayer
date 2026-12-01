//! Fixture stretcher plugin that misbehaves on request.
//!
//! Its mode parameter selects what `process` does; the modes are defined in
//! `softaux_fixture_model::faulty_stretcher`. The mode can be set at
//! `prepare` or with `set-param`, so a test can let the plugin run well for
//! a while and then make it fail. `drain` always returns nothing.

use std::cell::Cell;
use std::hint::black_box;

use bindings::exports::softaux::plugin::stretcher::{Guest, Rate, StretchConfig, Stretched};
use bindings::softaux::plugin::types::{ParamValue, PluginError};
use softaux_fixture_model::faulty_stretcher::{
    BEYOND_BY, ERROR_TEXT, Mode, PARAM_MODE, PARAM_WORK, TOO_MANY_TIMES,
};

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Good) };
    static WORK: Cell<u32> = const { Cell::new(0) };
    static CHANNELS: Cell<usize> = const { Cell::new(1) };
    /// Frames of input given so far.
    static TAKEN: Cell<u64> = const { Cell::new(0) };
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
    fn prepare(config: StretchConfig, params: Vec<ParamValue>) -> Result<(), PluginError> {
        for (index, value) in params.iter().enumerate() {
            apply(index as u32, value);
        }
        CHANNELS.set(config.channels.max(1) as usize);
        TAKEN.set(0);
        Ok(())
    }

    fn process(mut samples: Vec<f32>, _rate: Rate) -> Result<Stretched, PluginError> {
        let frames = (samples.len() / CHANNELS.get()) as u64;
        let before = TAKEN.get();
        TAKEN.set(before + frames);
        let mut position = before as f64;

        match MODE.get() {
            Mode::Good => {}
            Mode::Trap => std::process::abort(),
            Mode::Hang => loop {
                std::hint::spin_loop();
            },
            Mode::PartFrame => {
                samples.pop();
            }
            Mode::TooManyFrames => samples = samples.repeat(TOO_MANY_TIMES),
            Mode::PositionBackwards => position = 0.0,
            Mode::PositionBeyond => position = (before + frames) as f64 + BEYOND_BY,
            Mode::NonFinite => samples.fill(f32::NAN),
            Mode::Slow => {
                let mut accumulator = 0u32;
                for _ in 0..frames * u64::from(WORK.get()) {
                    accumulator = black_box(accumulator.wrapping_mul(31).wrapping_add(7));
                }
                black_box(accumulator);
            }
            Mode::Error => return Err(PluginError::Failed(ERROR_TEXT.into())),
        }
        Ok(Stretched { samples, position })
    }

    fn drain(_rate: Rate) -> Result<Stretched, PluginError> {
        Ok(Stretched {
            samples: Vec::new(),
            position: TAKEN.get() as f64,
        })
    }

    fn reset() {
        TAKEN.set(0);
    }

    fn set_param(param: u32, value: ParamValue) {
        apply(param, &value);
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
    world: "stretcher-plugin",
    });

    use super::Plugin;

    export!(Plugin);
}
