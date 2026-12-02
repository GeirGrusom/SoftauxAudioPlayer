//! `DspInstance::process` must not allocate on the host side: it runs on the
//! render thread for every block. This file holds that one measurement, in a
//! test binary of its own because it replaces the global allocator in order
//! to count.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Duration;

use softaux_plugin_host::dsp::{DspInstance, DspTimeLimits, ParamChange, ParamValue, StreamConfig};
use softaux_plugin_host::engine;
use softaux_plugin_host::host_state::Assets;
use softaux_plugin_host::manifest::PluginKind;
use softaux_plugin_host::sandbox::{InstanceConfig, PluginRuntime};
use softaux_test_fixtures::Fixture;
use wasmtime::component::Component;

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

// miri-skip: the test in this file runs compiled WebAssembly, which Miri cannot execute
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

// nornheim: SOFT-10/AC8
#[test]
fn a_run_of_process_calls_makes_no_allocation_on_the_calling_thread() {
    let runtime = PluginRuntime::new(engine::new().unwrap()).unwrap();
    let component = Component::new(runtime.engine(), Fixture::Gain.component()).unwrap();
    let mut instance = DspInstance::prepare(
        &runtime,
        &component,
        InstanceConfig {
            kind: PluginKind::Dsp,
            plugin: None,
            memory_ceiling: 64 * 1024 * 1024,
            assets: Assets::none(),
        },
        StreamConfig {
            sample_rate: 48_000,
            channels: 2,
            max_block_frames: 1024,
            max_output_frames: 1024,
        },
        &[ParamValue::Number(0.5)],
        DspTimeLimits::default(),
    )
    .unwrap();
    let mut block = vec![0.25f32; 2048];
    let changes = [ParamChange {
        param: 0,
        value: ParamValue::Number(0.75),
        offset: 10,
    }];
    let limit = Duration::from_secs(5);
    // The first calls may initialise state lazily; they are not measured.
    for _ in 0..100 {
        instance.process(&mut block, &changes, limit).unwrap();
    }

    let before = ALLOCATIONS.get();
    for _ in 0..10_000 {
        instance.process(&mut block, &changes, limit).unwrap();
    }
    let after = ALLOCATIONS.get();

    assert_eq!(after - before, 0);
}
