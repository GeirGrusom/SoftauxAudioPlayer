//! Host bindings generated from the WIT package `softaux:plugin` in `wit/`.
//!
//! One module per plugin kind, each generated from the world for that kind.
//! The WIT files are the contract; nothing here is written by hand. A change
//! to the WIT that does not parse, or a world that does not resolve, fails the
//! build of this crate.

/// Bindings for the `decoder-plugin` world.
pub mod decoder_plugin {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "decoder-plugin",
    });
}

/// Bindings for the `dsp-plugin` world.
pub mod dsp_plugin {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "dsp-plugin",
    });
}

/// Bindings for the `visualizer-plugin` world.
///
/// The `gpu` interface it imports is a placeholder until SOFT-27.
pub mod visualizer_plugin {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "visualizer-plugin",
    });
}
