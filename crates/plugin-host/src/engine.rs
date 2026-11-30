//! The one Wasmtime engine all plugins share.

use wasmtime::{Config, Engine, OptLevel};

/// The configuration plugins are compiled and run with.
///
/// - The Component Model is on: plugins are components.
/// - Epoch interruption is on: it is how a call that does not return is
///   aborted, and it is cheap enough to leave on for audio.
/// - Code is optimized for speed. Compilation happens ahead of use on a
///   worker, so its duration is not a concern.
pub fn config() -> Config {
    let mut config = Config::new();
    config.wasm_component_model(true);
    config.epoch_interruption(true);
    config.cranelift_opt_level(OptLevel::Speed);
    config
}

/// Creates an engine that compiles for another machine than this one, named
/// by its target triple. Its code cannot be run here; it is for precompiling
/// the plugins a package of the player carries. Code compiled for a target
/// uses only what every processor of that architecture has, so it loads on
/// any of them. It needs Wasmtime built with the architecture's compiler.
pub fn for_target(triple: &str) -> wasmtime::Result<Engine> {
    let mut config = config();
    config.target(triple)?;
    Engine::new(&config)
}

/// Creates the engine. One is created at start-up and shared.
pub fn new() -> wasmtime::Result<Engine> {
    Engine::new(&config())
}
