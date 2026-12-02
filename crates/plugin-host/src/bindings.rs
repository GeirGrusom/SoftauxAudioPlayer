//! Host bindings generated from the WIT package `softaux:plugin` in `wit/`.
//!
//! One module per plugin kind, each generated from the world for that kind.
//! The WIT files are the contract; nothing here is written by hand. A change
//! to the WIT that does not parse, or a world that does not resolve, fails the
//! build of this crate.
//!
//! The interfaces every world shares (`types` and `host`) are generated once,
//! with the DSP world, and reused by the others, so that a parameter value or
//! the host functions are the same Rust items whatever the plugin kind.

/// Bindings for the `dsp-plugin` world, and the shared interfaces.
pub mod dsp_plugin {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "dsp-plugin",
        additional_derives: [PartialEq],
    });
}

/// The interfaces shared by all worlds.
pub use dsp_plugin::softaux::plugin::{host, types};

/// Bindings for the `decoder-plugin` world.
pub mod decoder_plugin {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "decoder-plugin",
        additional_derives: [PartialEq],
        with: {
            "softaux:plugin/host": super::host,
            "softaux:plugin/types": super::types,
            "softaux:plugin/io.input-stream": crate::io::InputStream,
        },
    });
}

/// The read-only input stream interface, imported only by decoders.
pub use decoder_plugin::softaux::plugin::io;

/// Bindings for the `stretcher-plugin` world.
pub mod stretcher_plugin {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "stretcher-plugin",
        additional_derives: [PartialEq],
        with: {
            "softaux:plugin/host": super::host,
            "softaux:plugin/types": super::types,
        },
    });
}

// The `visualizer-plugin` world is bound in the Visualization Host, which
// owns the GPU objects its `gpu` interface hands out.
