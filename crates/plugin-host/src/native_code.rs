//! Turning stored native code back into a component.
//!
//! This is the one place where the host hands bytes to the processor as code
//! without compiling them itself, which no check inside the process can make
//! safe. It is kept apart so that the rule about where those bytes may come
//! from has a single place to be enforced.
// miri-skip: the only unsafe call maps machine code produced by Cranelift, which Miri cannot execute
#![allow(
    unsafe_code,
    reason = "loading compiled plugin code through Wasmtime, which declares the operation unsafe because it trusts its input to be code Wasmtime produced"
)]

use wasmtime::Engine;
use wasmtime::component::Component;

/// Loads native code that `Engine::precompile_component` produced.
///
/// # Safety
///
/// `code` must be the unmodified output of `precompile_component`. The caller
/// must have obtained it from a location only this player or its installer
/// writes to (the compiled-code cache in the user's cache directory, or the
/// files installed beside the bundled plugins), and must have verified the
/// checksum stored with it. Code from anywhere else, in particular from a
/// plugin package, must never be passed here: a plugin could then run
/// arbitrary native code outside the sandbox.
pub(crate) unsafe fn load(engine: &Engine, code: &[u8]) -> wasmtime::Result<Component> {
    // SAFETY: the caller guarantees that `code` is what Wasmtime serialized.
    // Wasmtime itself checks that it was produced by a compatible version and
    // configuration and returns an error otherwise.
    unsafe { Component::deserialize(engine, code) }
}
