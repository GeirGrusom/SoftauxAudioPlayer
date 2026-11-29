//! The block arena: a global allocator that serves requests by bumping a
//! pointer inside a region reserved at `prepare`.
//!
//! The Component Model places list arguments in guest memory by calling the
//! guest's allocation function, so every `process` call asks for memory. Once
//! the arena is reserved, those requests are served from it: nothing is
//! searched, split or grown. When the last arena allocation of a call has been
//! released (which the generated post-return function does for the returned
//! block), the arena is empty again and the pointer returns to the start.
//!
//! A request that does not fit the arena falls back to the general allocator
//! and is counted, so the host can see that it happened.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

// WebAssembly here is single-threaded. Atomics are used only because statics
// must be `Sync`; they compile to plain loads and stores.

/// Start of the arena, or 0 before `reserve`.
static BASE: AtomicUsize = AtomicUsize::new(0);
static CAPACITY: AtomicUsize = AtomicUsize::new(0);
/// Bytes handed out since the arena was last empty.
static USED: AtomicUsize = AtomicUsize::new(0);
/// Arena allocations not yet released.
static LIVE: AtomicUsize = AtomicUsize::new(0);

static TOTAL_REQUESTS: AtomicU64 = AtomicU64::new(0);
static ARENA_REQUESTS: AtomicU64 = AtomicU64::new(0);
static GENERAL_REQUESTS: AtomicU64 = AtomicU64::new(0);
static HIGH_WATER: AtomicU64 = AtomicU64::new(0);

struct ArenaAllocator;

#[global_allocator]
static ALLOCATOR: ArenaAllocator = ArenaAllocator;

/// Reserves the arena. Called once, from `prepare`.
pub fn reserve(bytes: usize) {
    if BASE.load(Relaxed) != 0 {
        return;
    }
    // Leaked on purpose: the arena lives as long as the instance.
    let region = Box::leak(vec![0u8; bytes].into_boxed_slice());
    CAPACITY.store(region.len(), Relaxed);
    BASE.store(region.as_mut_ptr() as usize, Relaxed);
}

/// Allocation requests since instantiation: total, served by the arena, served
/// by the general allocator; and the most bytes the arena has held at once.
pub fn counters() -> [u64; 4] {
    [
        TOTAL_REQUESTS.load(Relaxed),
        ARENA_REQUESTS.load(Relaxed),
        GENERAL_REQUESTS.load(Relaxed),
        HIGH_WATER.load(Relaxed),
    ]
}

fn in_arena(address: usize) -> bool {
    let base = BASE.load(Relaxed);
    base != 0 && address >= base && address < base + CAPACITY.load(Relaxed)
}

// SAFETY: `alloc` returns either a block from `System`, or a block inside the
// leaked arena region that starts at an address aligned for `layout`, is
// `layout.size()` bytes long and does not overlap any other live arena block:
// blocks are carved out in increasing address order, and `USED` only returns to
// zero when `LIVE` shows that no arena block is in use. `dealloc` returns
// `System` blocks to `System` with the layout they were allocated with and
// never passes an arena address to it.
unsafe impl GlobalAlloc for ArenaAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        TOTAL_REQUESTS.fetch_add(1, Relaxed);

        let base = BASE.load(Relaxed);
        if base != 0 {
            let start = (base + USED.load(Relaxed)).next_multiple_of(layout.align());
            let end = start + layout.size();
            if end <= base + CAPACITY.load(Relaxed) {
                USED.store(end - base, Relaxed);
                LIVE.fetch_add(1, Relaxed);
                ARENA_REQUESTS.fetch_add(1, Relaxed);
                HIGH_WATER.fetch_max((end - base) as u64, Relaxed);
                return start as *mut u8;
            }
        }

        GENERAL_REQUESTS.fetch_add(1, Relaxed);
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract for
        // `layout`, which is passed on unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        if in_arena(pointer as usize) {
            if LIVE.fetch_sub(1, Relaxed) == 1 {
                USED.store(0, Relaxed);
            }
            return;
        }
        // SAFETY: the block is outside the arena, so `alloc` obtained it from
        // `System` with this same layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}
