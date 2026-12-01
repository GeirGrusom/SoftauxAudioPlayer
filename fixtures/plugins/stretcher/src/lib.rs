//! Fixture stretcher plugin: changes the tempo by repeating frames or leaving
//! them out.
//!
//! Its behaviour is defined by `softaux_fixture_model::stretcher`, which the
//! tests use to work out the output it must produce. Parameter 0 is the number
//! of frames it holds back, read when it is prepared. It does not act on the
//! pitch.

use std::cell::RefCell;

use bindings::exports::softaux::plugin::stretcher::{Guest, Rate, StretchConfig, Stretched};
use bindings::softaux::plugin::types::{ParamValue, PluginError};
use softaux_fixture_model::stretcher::{self as model, PARAM_HOLD, Stretcher};

thread_local! {
    static STATE: RefCell<Option<Stretcher>> = const { RefCell::new(None) };
}

fn stretched(from: model::Stretched) -> Stretched {
    Stretched {
        samples: from.samples,
        position: from.position,
    }
}

fn not_prepared() -> PluginError {
    PluginError::Failed("not prepared".into())
}

struct Plugin;

impl Guest for Plugin {
    fn prepare(config: StretchConfig, params: Vec<ParamValue>) -> Result<(), PluginError> {
        if config.channels == 0 {
            return Err(PluginError::Unsupported("no channels".into()));
        }
        let hold = match params.get(PARAM_HOLD as usize) {
            Some(ParamValue::Integer(hold)) => (*hold).max(0) as usize,
            _ => 0,
        };
        STATE.set(Some(Stretcher::holding(config.channels as usize, hold)));
        Ok(())
    }

    fn process(samples: Vec<f32>, rate: Rate) -> Result<Stretched, PluginError> {
        STATE.with_borrow_mut(|state| {
            let state = state.as_mut().ok_or_else(not_prepared)?;
            Ok(stretched(state.process(&samples, f64::from(rate.tempo))))
        })
    }

    fn drain(_rate: Rate) -> Result<Stretched, PluginError> {
        STATE.with_borrow_mut(|state| {
            let state = state.as_mut().ok_or_else(not_prepared)?;
            Ok(stretched(state.drain()))
        })
    }

    fn reset() {
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.reset();
            }
        });
    }

    fn set_param(_param: u32, _value: ParamValue) {}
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
