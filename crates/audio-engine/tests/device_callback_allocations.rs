//! The device callback runs on the operating system's audio thread and must
//! not allocate. This file holds that one measurement, in a test binary of
//! its own because it replaces the global allocator in order to count.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use softaux_audio_engine::output::{DeviceCallback, OutputControls};
use softaux_platform::audio_device::{CallbackTiming, OutputBuffer, OutputCallback};

thread_local! {
    /// Allocation requests made by this thread.
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

/// Counts the allocation requests each thread makes, and otherwise is the
/// system allocator.
struct CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn count() {
    ALLOCATIONS.set(ALLOCATIONS.get() + 1);
}

#[allow(
    unsafe_code,
    reason = "a counting global allocator is how a test observes allocations, and implementing GlobalAlloc cannot be done without unsafe"
)]
// SAFETY: every method forwards to `System` with the arguments it was given,
// so `System`'s guarantees are this allocator's. The only addition is a
// counter in a thread-local that is const-initialized and has no destructor,
// so touching it allocates nothing and is valid at any point in a thread's
// life.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: forwarded unchanged; the caller upholds the contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: forwarded unchanged; the caller upholds the contract.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        // SAFETY: forwarded unchanged; the caller upholds the contract.
        unsafe { System.realloc(pointer, layout, new_size) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: forwarded unchanged; the caller upholds the contract.
        unsafe { System.dealloc(pointer, layout) }
    }
}

// nornheim: SOFT-12/AC12
#[test]
fn a_run_of_callbacks_through_underrun_and_recovery_makes_no_allocation() {
    let (mut rendered, consumer) = rtrb::RingBuffer::new(1 << 16);
    let (producer, mut events) = rtrb::RingBuffer::new(64);
    let controls = Arc::new(OutputControls::new(0.8));
    let mut callback = DeviceCallback::new(consumer, producer, Arc::clone(&controls), 48_000, 2);
    let mut float_buffer = vec![0.0f32; 1024];
    let mut integer_buffer = vec![0i16; 1024];

    // Miri interprets every sample, some thousands of times slower than the
    // machine runs them. Under it the run is cut to the fewest rounds that
    // still go through every change below.
    let rounds: u32 = if cfg!(miri) { 24 } else { 2_000 };

    let before = ALLOCATIONS.get();
    for round in 0..rounds {
        // Audio arrives in two rounds out of three, so the buffer runs dry
        // and recovers again and again; volume and mute change as well.
        if round % 3 != 0 {
            for _ in 0..2048 {
                let _ = rendered.push(0.25);
            }
        }
        controls.set_volume(if round % 7 == 0 { 0.3 } else { 0.8 });
        controls.set_muted(round % 11 == 0);
        callback.render(OutputBuffer::F32(&mut float_buffer), CallbackTiming::now());
        callback.render(
            OutputBuffer::I16(&mut integer_buffer),
            CallbackTiming::now(),
        );
        while events.pop().is_ok() {}
    }
    let after = ALLOCATIONS.get();

    assert_eq!(after - before, 0);
}
