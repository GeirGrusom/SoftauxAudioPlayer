//! Guest-side support for the test fixture plugins.
//!
//! This is a small stand-in for the support library the plugin SDK will
//! provide. Its one job is the block arena that keeps a DSP plugin's `process`
//! away from the general-purpose allocator.

pub mod arena;

pub use arena::{BlockArena, Counters};

/// The allocator of a fixture plugin. On WebAssembly it is the global
/// allocator; elsewhere it is an ordinary value, which is what lets the
/// arena's own tests run natively.
#[cfg_attr(target_arch = "wasm32", global_allocator)]
static ARENA: BlockArena = BlockArena::new();

/// Reserves the plugin's block arena. Called from `prepare`.
pub fn reserve_block_arena(bytes: usize) {
    ARENA.reserve(bytes);
}

/// The counters of the plugin's allocator.
pub fn allocation_counters() -> Counters {
    ARENA.counters()
}
