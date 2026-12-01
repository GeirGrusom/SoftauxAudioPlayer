//! Fixture stretcher plugin that misbehaves on request.
//!
//! Its mode parameter selects what `process` does; the modes are defined in
//! `softaux_fixture_model::faulty_stretcher`. The mode can be set at
//! `prepare` or with `set-param`, and a parameter says how many frames of
//! input the plugin takes before it misbehaves, so a test can let it run
//! well for a while and then make it fail. Until then, and in every mode
//! that returns, it stretches as the stretcher fixture does, holding nothing
//! back, so `drain` always returns nothing.

use std::cell::{Cell, RefCell};
use std::hint::black_box;

use bindings::exports::softaux::plugin::stretcher::{Guest, Rate, StretchConfig, Stretched};
use bindings::softaux::plugin::types::{ParamValue, PluginError};
use softaux_fixture_model::faulty_stretcher::{
    BEYOND_BY, ERROR_TEXT, Mode, PARAM_GOOD_FRAMES, PARAM_MODE, PARAM_WORK, TOO_MANY_TIMES,
};
use softaux_fixture_model::stretcher::Stretcher;

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Good) };
    static WORK: Cell<u32> = const { Cell::new(0) };
    static GOOD_FRAMES: Cell<u64> = const { Cell::new(0) };
    static CHANNELS: Cell<usize> = const { Cell::new(1) };
    static STRETCHER: RefCell<Option<Stretcher>> = const { RefCell::new(None) };
    /// Frames of input given so far.
    static TAKEN: Cell<u64> = const { Cell::new(0) };
}

fn apply(param: u32, value: &ParamValue) {
    match (param, value) {
        (PARAM_MODE, ParamValue::Choice(choice)) => MODE.set(Mode::from_choice(*choice)),
        (PARAM_WORK, ParamValue::Integer(work)) => WORK.set((*work).max(0) as u32),
        (PARAM_GOOD_FRAMES, ParamValue::Integer(frames)) => {
            GOOD_FRAMES.set((*frames).max(0) as u64);
        }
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
        STRETCHER.set(Some(Stretcher::new(config.channels.max(1) as usize)));
        TAKEN.set(0);
        Ok(())
    }

    fn process(samples: Vec<f32>, rate: Rate) -> Result<Stretched, PluginError> {
        let frames = (samples.len() / CHANNELS.get()) as u64;
        let before = TAKEN.get();
        TAKEN.set(before + frames);
        let stretched = STRETCHER.with_borrow_mut(|stretcher| {
            stretcher
                .as_mut()
                .map(|stretcher| stretcher.process(&samples, f64::from(rate.tempo)))
        });
        let Some(stretched) = stretched else {
            return Err(PluginError::Failed("not prepared".into()));
        };
        let (mut samples, mut position) = (stretched.samples, stretched.position);
        let mode = if before >= GOOD_FRAMES.get() {
            MODE.get()
        } else {
            Mode::Good
        };

        match mode {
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
        STRETCHER.with_borrow_mut(|stretcher| {
            if let Some(stretcher) = stretcher {
                stretcher.reset();
            }
        });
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
