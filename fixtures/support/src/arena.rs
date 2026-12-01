//! The block arena: an allocator that serves requests by bumping a pointer
//! inside a region reserved up front.
//!
//! The Component Model places list arguments in guest memory by calling the
//! guest's allocation function, so every `process` call asks for memory. Once
//! the arena is reserved, requests are served from it: nothing is searched,
//! split or grown. Releasing an arena block only lowers a count, and when the
//! last block has been released the pointer returns to the start. The
//! generated post-return step releases the block a call returned, so the arena
//! is empty again after every call.
//!
//! A request that does not fit falls back to the general-purpose allocator and
//! is counted, so that the host can see it happened.
//!
//! The design was settled by a prototype; see
//! `prototypes/process-allocation/README.md`.
#![allow(
    unsafe_code,
    reason = "implementing GlobalAlloc, the boundary between Rust and its allocator, cannot be done without unsafe"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

/// Allocation requests an allocator has seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counters {
    /// Requests in total.
    pub total: u64,
    /// Requests served from the arena.
    pub arena: u64,
    /// Requests served by the general-purpose allocator.
    pub general: u64,
    /// The most bytes the arena has held at once.
    pub high_water: u64,
}

/// See the module documentation.
///
/// Fixture plugins are single-threaded WebAssembly. The fields are atomics
/// only because a `static` must be `Sync`; an arena must not be used from two
/// threads at once.
pub struct BlockArena {
    /// Start of the region, or 0 before `reserve`.
    base: AtomicUsize,
    capacity: AtomicUsize,
    /// Bytes handed out since the arena was last empty.
    used: AtomicUsize,
    /// Arena blocks not yet released.
    live: AtomicUsize,
    total_requests: AtomicU64,
    arena_requests: AtomicU64,
    general_requests: AtomicU64,
    high_water: AtomicU64,
}

/// Alignment of the region itself. No request in the fixtures needs more.
const REGION_ALIGN: usize = 16;

impl Default for BlockArena {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockArena {
    pub const fn new() -> Self {
        Self {
            base: AtomicUsize::new(0),
            capacity: AtomicUsize::new(0),
            used: AtomicUsize::new(0),
            live: AtomicUsize::new(0),
            total_requests: AtomicU64::new(0),
            arena_requests: AtomicU64::new(0),
            general_requests: AtomicU64::new(0),
            high_water: AtomicU64::new(0),
        }
    }

    fn region_layout(bytes: usize) -> Layout {
        Layout::from_size_align(bytes, REGION_ALIGN).expect("a valid arena size")
    }

    /// Reserves the region. A second call does nothing: the arena keeps the
    /// size it was first given.
    pub fn reserve(&self, bytes: usize) {
        if bytes == 0 || self.base.load(Relaxed) != 0 {
            return;
        }
        // SAFETY: the layout has a non-zero size.
        let region = unsafe { System.alloc(Self::region_layout(bytes)) };
        assert!(!region.is_null(), "the arena region could not be allocated");
        self.capacity.store(bytes, Relaxed);
        self.base.store(region as usize, Relaxed);
    }

    /// The addresses of the reserved region, or `None` before `reserve`.
    pub fn region(&self) -> Option<Range<usize>> {
        let base = self.base.load(Relaxed);
        (base != 0).then(|| base..base + self.capacity.load(Relaxed))
    }

    pub fn counters(&self) -> Counters {
        Counters {
            total: self.total_requests.load(Relaxed),
            arena: self.arena_requests.load(Relaxed),
            general: self.general_requests.load(Relaxed),
            high_water: self.high_water.load(Relaxed),
        }
    }

    fn contains(&self, address: usize) -> bool {
        self.region()
            .is_some_and(|region| region.contains(&address))
    }

    /// Carves a block out of the arena, or returns `None` when the arena is
    /// not reserved or the block does not fit.
    fn take(&self, layout: Layout) -> Option<*mut u8> {
        let region = self.region()?;
        let start =
            (region.start + self.used.load(Relaxed)).checked_next_multiple_of(layout.align())?;
        let end = start.checked_add(layout.size())?;
        if end > region.end {
            return None;
        }
        self.used.store(end - region.start, Relaxed);
        self.live.fetch_add(1, Relaxed);
        self.arena_requests.fetch_add(1, Relaxed);
        self.high_water
            .fetch_max((end - region.start) as u64, Relaxed);
        Some(start as *mut u8)
    }
}

impl Drop for BlockArena {
    fn drop(&mut self) {
        if let Some(region) = self.region() {
            // SAFETY: the region was allocated by `System` in `reserve` with
            // this layout, and nothing can use the arena after it is dropped.
            unsafe { System.dealloc(region.start as *mut u8, Self::region_layout(region.len())) }
        }
    }
}

// SAFETY: `alloc` returns either a block from `System`, or a block inside the
// reserved region that starts at an address aligned for `layout`, is
// `layout.size()` bytes long and overlaps no other live arena block: blocks are
// carved out in increasing address order, and `used` returns to zero only when
// `live` shows that no arena block is in use. `dealloc` gives `System` blocks
// back to `System` with the layout they were allocated with and never passes
// it an arena address.
unsafe impl GlobalAlloc for BlockArena {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.total_requests.fetch_add(1, Relaxed);
        if let Some(block) = self.take(layout) {
            return block;
        }
        self.general_requests.fetch_add(1, Relaxed);
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract for
        // `layout`, which is passed on unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        if self.contains(pointer as usize) {
            if self.live.fetch_sub(1, Relaxed) == 1 {
                self.used.store(0, Relaxed);
            }
            return;
        }
        // SAFETY: the block is outside the arena, so `alloc` obtained it from
        // `System` with this same layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORD: Layout = Layout::new::<u64>();

    fn bytes(size: usize) -> Layout {
        Layout::from_size_align(size, 1).unwrap()
    }

    fn request(arena: &BlockArena, layout: Layout) -> *mut u8 {
        // SAFETY: every layout used in these tests has a non-zero size.
        unsafe { arena.alloc(layout) }
    }

    fn release(arena: &BlockArena, pointer: *mut u8, layout: Layout) {
        // SAFETY: each test releases only blocks it obtained from `request` on
        // the same arena with the same layout, and releases each once.
        unsafe { arena.dealloc(pointer, layout) }
    }

    fn reserved(size: usize) -> BlockArena {
        let arena = BlockArena::new();
        arena.reserve(size);
        arena
    }

    // nornheim: SOFT-5
    #[test]
    fn first_request_is_served_at_the_start_of_the_region() {
        let arena = reserved(256);

        let block = request(&arena, WORD);

        assert_eq!(block as usize, arena.region().unwrap().start);
    }

    // nornheim: SOFT-5
    #[test]
    fn second_request_is_placed_directly_after_the_first() {
        let arena = reserved(256);
        let first = request(&arena, bytes(24));

        let second = request(&arena, bytes(8));

        assert_eq!(second as usize, first as usize + 24);
    }

    // nornheim: SOFT-5
    #[test]
    fn request_is_placed_at_the_next_address_aligned_for_its_layout() {
        let arena = reserved(256);
        request(&arena, bytes(3));

        let block = request(&arena, WORD);

        assert_eq!(block as usize, arena.region().unwrap().start + 8);
    }

    // nornheim: SOFT-5
    #[test]
    fn request_after_all_blocks_are_released_is_served_at_the_start_again() {
        let arena = reserved(256);
        let first = request(&arena, bytes(100));
        let second = request(&arena, bytes(100));
        release(&arena, first, bytes(100));
        release(&arena, second, bytes(100));

        let block = request(&arena, bytes(100));

        assert_eq!(block as usize, arena.region().unwrap().start);
    }

    // nornheim: SOFT-5
    #[test]
    fn request_while_another_block_is_live_is_placed_after_everything_handed_out() {
        let arena = reserved(256);
        let first = request(&arena, bytes(100));
        request(&arena, bytes(50));
        release(&arena, first, bytes(100));

        let block = request(&arena, bytes(10));

        assert_eq!(block as usize, arena.region().unwrap().start + 150);
    }

    // nornheim: SOFT-5
    #[test]
    fn request_larger_than_the_arena_is_counted_as_served_by_the_general_allocator() {
        let arena = reserved(64);

        let block = request(&arena, bytes(1000));
        release(&arena, block, bytes(1000));

        assert_eq!(
            arena.counters(),
            Counters {
                total: 1,
                arena: 0,
                general: 1,
                high_water: 0,
            }
        );
    }

    // nornheim: SOFT-5
    #[test]
    fn request_before_the_arena_is_reserved_is_counted_as_served_by_the_general_allocator() {
        let arena = BlockArena::new();

        let block = request(&arena, WORD);
        release(&arena, block, WORD);

        assert_eq!(arena.counters().general, 1);
    }

    // nornheim: SOFT-5
    #[test]
    fn high_water_is_the_most_bytes_held_at_once() {
        let arena = reserved(256);
        let first = request(&arena, bytes(40));
        let second = request(&arena, bytes(60));
        release(&arena, first, bytes(40));
        release(&arena, second, bytes(60));
        request(&arena, bytes(10));

        assert_eq!(arena.counters().high_water, 100);
    }

    // nornheim: SOFT-5
    #[test]
    fn second_reserve_keeps_the_region_of_the_first() {
        let arena = reserved(64);
        let region = arena.region();

        arena.reserve(1024);

        assert_eq!(arena.region(), region);
    }
}
