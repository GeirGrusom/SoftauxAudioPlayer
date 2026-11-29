//! Prototype harness: calls a DSP plugin's `process` a million times per block
//! size and reports what it cost in allocations, memory and time.
//!
//! Usage: prototype-process-harness <component.wasm> [calls-per-block-size]
//!
//! See ../README.md for what is being answered and what the numbers mean.

mod counting_allocator;

use std::time::Instant;

use wasmtime::component::{Component, HasSelf, Linker, TypedFunc, WasmList};
use wasmtime::{Config, Engine, ResourceLimiter, Store};

use exports::softaux::plugin::dsp::StreamConfig;
use softaux::plugin::types::{ParamChange, ParamValue};

wasmtime::component::bindgen!({
    path: "../../../wit",
    world: "dsp-plugin",
});

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: usize = 2;
const MAX_BLOCK_FRAMES: usize = 1024;
const BLOCK_SIZES: [usize; 5] = [64, 128, 256, 512, 1024];
const GAIN: f32 = 0.5;

/// Tracks the guest's linear memory and, once `deny_growth` is set, refuses
/// to let it grow, as the Plugin Host will while an instance is in a chain.
#[derive(Default)]
struct Limits {
    memory_bytes: usize,
    growth_requests: u64,
    deny_growth: bool,
}

impl ResourceLimiter for Limits {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.growth_requests += 1;
        if self.deny_growth {
            return Ok(false);
        }
        self.memory_bytes = desired;
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        _desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(true)
    }
}

#[derive(Default)]
struct State {
    limits: Limits,
}

impl softaux::plugin::host::Host for State {
    fn log(&mut self, _level: softaux::plugin::host::LogLevel, _message: String) {}

    fn asset(&mut self, _name: String) -> Option<Vec<u8>> {
        None
    }
}

/// The guest allocator's counters, which the prototype plugins return from
/// `save-state`: requests in total, served by the arena, served by the general
/// allocator, and the arena's high-water mark in bytes.
#[derive(Clone, Copy)]
struct GuestCounters {
    total: u64,
    arena: u64,
    general: u64,
    high_water: u64,
}

fn guest_counters(plugin: &DspPlugin, store: &mut Store<State>) -> wasmtime::Result<GuestCounters> {
    let bytes = plugin.softaux_plugin_dsp().call_save_state(store)?;
    let field = |index: usize| {
        let start = index * 8;
        u64::from_le_bytes(bytes[start..start + 8].try_into().expect("eight bytes"))
    };
    Ok(GuestCounters {
        total: field(0),
        arena: field(1),
        general: field(2),
        high_water: field(3),
    })
}

/// How the host receives the processed block.
#[derive(Clone, Copy, PartialEq)]
enum Receive {
    /// The generated binding: the result is copied into a new `Vec<f32>`.
    NewVec,
    /// A `WasmList<f32>` handle, read element by element into a buffer the
    /// host already owns.
    IntoHostBuffer,
}

struct Measurement {
    receive: Receive,
    block_frames: usize,
    calls: usize,
    guest_requests: u64,
    guest_arena_requests: u64,
    guest_general_requests: u64,
    arena_high_water: u64,
    memory_before: usize,
    memory_after: usize,
    growth_requests: u64,
    host_allocations: u64,
    output_correct: bool,
    nanos: Vec<u32>,
}

type ProcessView = TypedFunc<(&'static [f32], &'static [ParamChange]), (WasmList<f32>,)>;

fn measure(
    plugin: &DspPlugin,
    process_view: &ProcessView,
    store: &mut Store<State>,
    receive: Receive,
    block_frames: usize,
    calls: usize,
) -> wasmtime::Result<Measurement> {
    let input: Vec<f32> = (0..block_frames * CHANNELS)
        .map(|i| (i as f32 * 0.01).sin())
        .collect();
    let changes = [ParamChange {
        param: 0,
        value: ParamValue::Number(GAIN),
        offset: 0,
    }];
    let mut output = vec![0.0f32; input.len()];
    let mut nanos = vec![0u32; calls];

    let guest_before = guest_counters(plugin, store)?;
    let memory_before = store.data().limits.memory_bytes;
    let growth_before = store.data().limits.growth_requests;
    let host_before = counting_allocator::allocations();

    for slot in &mut nanos {
        let start = Instant::now();
        match receive {
            Receive::NewVec => {
                let result =
                    plugin
                        .softaux_plugin_dsp()
                        .call_process(&mut *store, &input, &changes)?;
                output.copy_from_slice(&result);
            }
            Receive::IntoHostBuffer => {
                let (list,) = process_view.call(&mut *store, (&input, &changes))?;
                for (destination, sample) in output.iter_mut().zip(list.iter(&mut *store)?) {
                    *destination = sample?;
                }
            }
        }
        *slot = start.elapsed().as_nanos() as u32;
    }

    let host_allocations = counting_allocator::allocations() - host_before;
    let growth_requests = store.data().limits.growth_requests - growth_before;
    let memory_after = store.data().limits.memory_bytes;
    let guest_after = guest_counters(plugin, store)?;

    let output_correct = input
        .iter()
        .zip(&output)
        .all(|(input, output)| *output == *input * GAIN);

    Ok(Measurement {
        receive,
        block_frames,
        calls,
        guest_requests: guest_after.total - guest_before.total,
        guest_arena_requests: guest_after.arena - guest_before.arena,
        guest_general_requests: guest_after.general - guest_before.general,
        arena_high_water: guest_after.high_water,
        memory_before,
        memory_after,
        growth_requests,
        host_allocations,
        output_correct,
        nanos,
    })
}

/// The same work done natively, timed the same way: copy the block, apply the
/// gain, copy it out. It contains no WebAssembly, so its slowest calls show
/// how much of the worst-case time is the operating system interrupting the
/// thread rather than anything the plugin call does.
fn measure_native_baseline(block_frames: usize, calls: usize) -> Vec<u32> {
    let input: Vec<f32> = (0..block_frames * CHANNELS)
        .map(|i| (i as f32 * 0.01).sin())
        .collect();
    let mut scratch = vec![0.0f32; input.len()];
    let mut output = vec![0.0f32; input.len()];
    let mut nanos = vec![0u32; calls];

    for slot in &mut nanos {
        let start = Instant::now();
        scratch.copy_from_slice(std::hint::black_box(&input));
        for sample in &mut scratch {
            *sample *= std::hint::black_box(GAIN);
        }
        output.copy_from_slice(std::hint::black_box(&scratch));
        *slot = start.elapsed().as_nanos() as u32;
    }
    std::hint::black_box(&output);
    nanos.sort_unstable();
    nanos
}

fn percentile(sorted: &[u32], fraction: f64) -> u32 {
    let index = ((sorted.len() - 1) as f64 * fraction).round() as usize;
    sorted[index]
}

fn main() -> wasmtime::Result<()> {
    let mut arguments = std::env::args().skip(1);
    let path = arguments
        .next()
        .expect("usage: prototype-process-harness <component.wasm> [calls]");
    let calls: usize = arguments
        .next()
        .map(|text| text.parse().expect("calls must be a number"))
        .unwrap_or(1_000_000);

    let mut config = Config::new();
    config.wasm_component_model(true);
    // The design leaves epoch interruption on for audio, so its cost belongs
    // in the measurement.
    config.epoch_interruption(true);
    let engine = Engine::new(&config)?;
    let component = Component::from_file(&engine, &path)?;

    let mut linker = Linker::<State>::new(&engine);
    softaux::plugin::host::add_to_linker::<State, HasSelf<State>>(&mut linker, |state| state)?;

    let mut store = Store::new(&engine, State::default());
    store.limiter(|state| &mut state.limits);
    store.set_epoch_deadline(u64::MAX / 2);

    let instance = linker.instantiate(&mut store, &component)?;
    let plugin = DspPlugin::new(&mut store, &instance)?;

    let interface = instance
        .get_export_index(&mut store, None, "softaux:plugin/dsp@0.1.0")
        .expect("the component exports the dsp interface");
    let process_index = instance
        .get_export_index(&mut store, Some(&interface), "process")
        .expect("the dsp interface has process");
    let process_view: ProcessView = instance.get_typed_func(&mut store, process_index)?;

    plugin
        .softaux_plugin_dsp()
        .call_prepare(
            &mut store,
            StreamConfig {
                sample_rate: SAMPLE_RATE,
                channels: CHANNELS as u32,
                max_block_frames: MAX_BLOCK_FRAMES as u32,
            },
            &[ParamValue::Number(GAIN)],
        )?
        .expect("prepare succeeds");

    // From here on the instance is "in the chain": memory may not grow.
    store.data_mut().limits.deny_growth = true;

    let mut measurements = Vec::new();
    for receive in [Receive::IntoHostBuffer, Receive::NewVec] {
        for block_frames in BLOCK_SIZES {
            // Warm up caches and lazily initialised state before measuring.
            measure(
                &plugin,
                &process_view,
                &mut store,
                receive,
                block_frames,
                10_000,
            )?;
            measurements.push(measure(
                &plugin,
                &process_view,
                &mut store,
                receive,
                block_frames,
                calls,
            )?);
        }
    }

    println!("component: {path}");
    println!("calls per row: {calls}, {CHANNELS} channels at {SAMPLE_RATE} Hz\n");
    println!(
        "| Host receives result as | Frames | Guest requests | From arena | From general allocator | Arena high water (bytes) | Guest memory before / after (bytes) | Growth requests | Host allocations | Output correct | p50 ns | p99 ns | p99.9 ns | max ns |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    for measurement in &mut measurements {
        measurement.nanos.sort_unstable();
        let nanos = &measurement.nanos;
        println!(
            "| {} | {} | {} | {} | {} | {} | {} / {} | {} | {} | {} | {} | {} | {} | {} |",
            match measurement.receive {
                Receive::NewVec => "new Vec (generated binding)",
                Receive::IntoHostBuffer => "list view into host buffer",
            },
            measurement.block_frames,
            measurement.guest_requests,
            measurement.guest_arena_requests,
            measurement.guest_general_requests,
            measurement.arena_high_water,
            measurement.memory_before,
            measurement.memory_after,
            measurement.growth_requests,
            measurement.host_allocations,
            if measurement.output_correct {
                "yes"
            } else {
                "NO"
            },
            percentile(nanos, 0.50),
            percentile(nanos, 0.99),
            percentile(nanos, 0.999),
            nanos[nanos.len() - 1],
        );
    }

    println!("\nNative baseline (no WebAssembly), same thread and timing method:\n");
    println!("| Frames | p50 ns | p99 ns | p99.9 ns | max ns |");
    println!("|---|---|---|---|---|");
    for block_frames in BLOCK_SIZES {
        let nanos = measure_native_baseline(block_frames, calls);
        println!(
            "| {} | {} | {} | {} | {} |",
            block_frames,
            percentile(&nanos, 0.50),
            percentile(&nanos, 0.99),
            percentile(&nanos, 0.999),
            nanos[nanos.len() - 1],
        );
    }

    let guest_ok = measurements.iter().all(|m| {
        m.guest_general_requests == 0
            && m.guest_requests == m.guest_arena_requests
            && m.memory_before == m.memory_after
            && m.growth_requests == 0
            && m.output_correct
    });
    let host_ok = measurements
        .iter()
        .filter(|m| m.receive == Receive::IntoHostBuffer)
        .all(|m| m.host_allocations == 0);
    println!("\nguest: every request served by the arena, memory size unchanged: {guest_ok}");
    println!("host: zero allocations per call when reading through a list view: {host_ok}");
    println!("calls measured per row: {}", measurements[0].calls);

    if guest_ok && host_ok {
        Ok(())
    } else {
        Err(wasmtime::Error::msg(
            "a criterion was not met; see the table",
        ))
    }
}
