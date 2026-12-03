//! Fixture DSP plugin that imports a WASI interface, as a plugin built with a
//! toolchain that assumes WASI would. No world of `softaux:plugin` offers it:
//! the player must refuse to load the plugin and name the import.

use bindings::exports::softaux::plugin::dsp::{Guest, Processed, StreamConfig, StreamInfo};
use bindings::softaux::plugin::types::{ParamChange, ParamValue, PluginError};

thread_local! {
    static CHANNELS: std::cell::Cell<usize> = const { std::cell::Cell::new(1) };
}

struct Plugin;

impl Guest for Plugin {
    fn prepare(config: StreamConfig, _params: Vec<ParamValue>) -> Result<StreamInfo, PluginError> {
        // Using the import keeps it in the component.
        std::hint::black_box(bindings::wasi::clocks::monotonic_clock::now());
        CHANNELS.set(config.channels.max(1) as usize);
        Ok(StreamInfo {
            latency_frames: 0,
            tail_frames: 0,
        })
    }

    fn process(samples: Vec<f32>, _changes: Vec<ParamChange>) -> Processed {
        Processed {
            frames_read: (samples.len() / CHANNELS.get()) as u32,
            samples,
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
    path: ["../../../wit", "wasi-clocks", "wit"],
    world: "fixture:extra/dsp-with-extra-import",
    generate_all,
    });

    use super::Plugin;

    export!(Plugin);
}
