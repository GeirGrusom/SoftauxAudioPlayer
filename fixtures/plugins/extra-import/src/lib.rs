//! Fixture DSP plugin that imports an interface no world of `softaux:plugin`
//! offers. The player must refuse to load it and name the import.

use bindings::exports::softaux::plugin::dsp::{Guest, StreamConfig, StreamInfo};
use bindings::softaux::plugin::types::{ParamChange, ParamValue, PluginError};

struct Plugin;

impl Guest for Plugin {
    fn prepare(_config: StreamConfig, _params: Vec<ParamValue>) -> Result<StreamInfo, PluginError> {
        // Using the import keeps it in the component.
        bindings::fixture::extra::secret::leak("prepared");
        Ok(StreamInfo {
            latency_frames: 0,
            tail_frames: 0,
        })
    }

    fn process(samples: Vec<f32>, _changes: Vec<ParamChange>) -> Vec<f32> {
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
    path: ["../../../wit", "wit"],
    world: "fixture:extra/dsp-with-extra-import",
    generate_all,
    });

    use super::Plugin;

    export!(Plugin);
}
