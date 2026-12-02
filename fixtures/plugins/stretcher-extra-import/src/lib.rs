//! Fixture stretcher plugin that imports a WASI interface, as a plugin built
//! with a toolchain that assumes WASI would. The `stretcher-plugin` world
//! does not offer it: the player must refuse to load the plugin and name the
//! import.

use bindings::exports::softaux::plugin::stretcher::{Guest, Rate, StretchConfig, Stretched};
use bindings::softaux::plugin::types::{ParamValue, PluginError};

struct Plugin;

impl Guest for Plugin {
    fn prepare(_config: StretchConfig, _params: Vec<ParamValue>) -> Result<(), PluginError> {
        // Using the import keeps it in the component.
        std::hint::black_box(bindings::wasi::clocks::monotonic_clock::now());
        Ok(())
    }

    fn process(samples: Vec<f32>, _rate: Rate) -> Result<Stretched, PluginError> {
        Ok(Stretched {
            samples,
            position: 0.0,
        })
    }

    fn drain(_rate: Rate) -> Result<Stretched, PluginError> {
        Ok(Stretched {
            samples: Vec::new(),
            position: 0.0,
        })
    }

    fn reset() {}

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
    path: ["../../../wit", "../extra-import/wasi-clocks", "wit"],
    world: "fixture:stretcher-extra/stretcher-with-extra-import",
    generate_all,
    });

    use super::Plugin;

    export!(Plugin);
}
