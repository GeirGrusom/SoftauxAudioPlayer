//! Measures how long one plugin `process` call takes on a thread scheduled
//! the way the render thread is, for block sizes from 64 to 1024 frames.
//! A measurement taken by hand; not a test.
//!
//! Usage: cargo run --release -p softaux-audio-engine --example render_timing [calls]
//!
//! It answers what the allocation prototype (SOFT-3) could not: the worst
//! case, rather than the 99th percentile, when the thread is not at the mercy
//! of ordinary scheduling.

use std::time::{Duration, Instant};

use softaux_platform::thread_priority::{AudioPriority, promote_current_thread};
use softaux_plugin_host::dsp::{DspInstance, DspTimeLimits, ParamValue, StreamConfig};
use softaux_plugin_host::engine;
use softaux_plugin_host::host_state::Assets;
use softaux_plugin_host::manifest::PluginKind;
use softaux_plugin_host::sandbox::{InstanceConfig, PluginRuntime};
use softaux_test_fixtures::Fixture;
use wasmtime::component::Component;

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: usize = 2;
const BLOCK_SIZES: [usize; 5] = [64, 128, 256, 512, 1024];

fn main() {
    let calls: usize = std::env::args()
        .nth(1)
        .map(|text| text.parse().expect("calls must be a number"))
        .unwrap_or(1_000_000);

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
            sample_rate: SAMPLE_RATE,
            channels: CHANNELS as u32,
            max_block_frames: 1024,
            max_output_frames: 1024,
        },
        &[ParamValue::Number(0.5)],
        DspTimeLimits::default(),
    )
    .unwrap();

    let measurements = std::thread::Builder::new()
        .name("render".into())
        .spawn(move || {
            let priority = promote_current_thread(1024, SAMPLE_RATE);
            let scheduling = match &priority {
                AudioPriority::RealTime(_) => "real-time".to_owned(),
                AudioPriority::Normal { reason } => format!("normal (real-time refused: {reason})"),
            };
            let limit = Duration::from_secs(5);
            let mut rows = Vec::new();
            for frames in BLOCK_SIZES {
                let mut block = vec![0.25f32; frames * CHANNELS];
                let mut nanos = vec![0u32; calls];
                for _ in 0..10_000 {
                    instance.process(&mut block, &[], limit).unwrap();
                }
                for slot in &mut nanos {
                    let start = Instant::now();
                    instance.process(&mut block, &[], limit).unwrap();
                    *slot = start.elapsed().as_nanos() as u32;
                }
                nanos.sort_unstable();
                rows.push((frames, nanos));
            }
            drop(priority);
            (scheduling, rows)
        })
        .unwrap()
        .join()
        .unwrap();

    let (scheduling, rows) = measurements;
    println!("scheduling: {scheduling}");
    println!("calls per row: {calls}, {CHANNELS} channels at {SAMPLE_RATE} Hz, gain fixture\n");
    println!("| Frames | Block lasts | p50 | p99 | p99.9 | Slowest | Slowest / block |");
    println!("|---|---|---|---|---|---|---|");
    for (frames, nanos) in rows {
        let at = |fraction: f64| nanos[((nanos.len() - 1) as f64 * fraction).round() as usize];
        let block_nanos = frames as f64 / f64::from(SAMPLE_RATE) * 1e9;
        let slowest = nanos[nanos.len() - 1];
        println!(
            "| {frames} | {:.2} ms | {} ns | {} ns | {} ns | {:.1} µs | {:.2} % |",
            block_nanos / 1e6,
            at(0.50),
            at(0.99),
            at(0.999),
            f64::from(slowest) / 1000.0,
            f64::from(slowest) / block_nanos * 100.0,
        );
    }
}
