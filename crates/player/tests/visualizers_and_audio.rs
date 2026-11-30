//! Visualizers and the music: what is delivered to the device is the same
//! whether or not visualizers run, are switched, or misbehave.
//!
//! The engine plays a file to an output that takes audio at a device's
//! pace. What it delivers is read from the analysis tap, which is a copy of
//! every frame handed to the device. One run has no visualizer. The other
//! has the visualization thread drawing from the tap while the visualizer
//! is switched through every way of misbehaving the fixture has.

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use softaux_audio_engine::decode::TrackRequest;
use softaux_audio_engine::engine::{Engine, EngineConfig, EngineEvent};
use softaux_audio_engine::output::DEFAULT_BUFFER;
use softaux_audio_engine::output_device::IDLE_CLOSE;
use softaux_audio_engine::render::DEFAULT_BLOCK_FRAMES;
use softaux_platform::audio_device::{DeviceChoice, null_host};
use softaux_player::plugins::{self, PluginPaths};
use softaux_plugin_host::bindings::types::ParamValue;
use softaux_plugin_host::engine as wasm_engine;
use softaux_plugin_host::host_state::Assets;
use softaux_plugin_host::manifest::PluginKind;
use softaux_plugin_host::package::PACKAGE_EXTENSION;
use softaux_plugin_host::sandbox::{InstanceConfig, PluginRuntime};
use softaux_test_fixtures::Fixture;
use softaux_test_fixtures::model::sxpcm;
use softaux_test_fixtures::model::visualizer::Mode;
use softaux_visualization_host::gpu::{self, virtual_features, virtual_limits};
use softaux_visualization_host::host::{Command, VisualizationHost};
use softaux_visualization_host::scheduler::{TapAudio, VisualizerSpec};
use softaux_visualization_host::supervisor::Budgets;
use softaux_visualization_host::target::SurfaceSize;
use softaux_visualization_host::visualizer::VisualizerTimes;
use tempfile::TempDir;
use wasmtime::component::Component;

const SECONDS: u64 = 3;

/// Every way the fixture has of behaving, the faulty ones included.
const MODES: [Mode; 7] = [
    Mode::Good,
    Mode::Hang,
    Mode::Trap,
    Mode::Slow,
    Mode::Greedy,
    Mode::InvalidCall,
    Mode::LateShader,
];

fn spec(runtime: &PluginRuntime, mode: Mode) -> VisualizerSpec {
    VisualizerSpec {
        component: Component::new(runtime.engine(), Fixture::Visualizer.component()).unwrap(),
        config: InstanceConfig {
            kind: PluginKind::Visualizer,
            plugin: None,
            memory_ceiling: 64 * 1024 * 1024,
            assets: Assets::none(),
        },
        params: vec![ParamValue::Number(1.0), ParamValue::Choice(mode.choice())],
        gpu_memory: 64 * 1024 * 1024,
        // A hang is ended quickly, so that the next visualizer gets its turn.
        times: VisualizerTimes {
            frame: Duration::from_millis(100),
            ..VisualizerTimes::default()
        },
        budgets: Budgets::default(),
    }
}

/// Plays the file and returns what was delivered to the device, from the
/// first frame that is not silence to the last.
fn delivered(with_visualizers: bool) -> Vec<f32> {
    let directory = TempDir::new().unwrap();
    let plugin_directory = directory.path().join("plugins");
    std::fs::create_dir(&plugin_directory).unwrap();
    std::fs::write(
        plugin_directory.join(format!("pcm.{PACKAGE_EXTENSION}")),
        Fixture::PcmDecoder.package(),
    )
    .unwrap();
    // A signal that never repeats within the file and is never silent.
    let header = sxpcm::Header {
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: 16,
        frames: 48_000 * SECONDS,
        tags: Vec::new(),
        picture: None,
    };
    let samples: Vec<i32> = (0..header.frames)
        .flat_map(|frame| {
            let value = ((frame * 7919) % 20_001) as i32 - 10_000;
            [value.max(1), -value.max(1)]
        })
        .collect();
    let file = directory.path().join("signal.sxpcm");
    std::fs::write(&file, sxpcm::write_file(&header, &samples)).unwrap();

    let runtime = Arc::new(
        PluginRuntime::with_visualizer_imports(wasm_engine::new().unwrap(), &gpu::add_to_linker)
            .unwrap(),
    );
    let paths = PluginPaths {
        bundled: None,
        installed: plugin_directory,
        cache: directory.path().join("cache"),
    };
    let workers = plugins::compile_workers(&runtime, &paths);
    let decoders = Arc::new(RwLock::new(plugins::scan(&paths, &workers).decoders));
    let mut engine = Engine::start(EngineConfig {
        host: null_host(),
        device: DeviceChoice::Default,
        idle_close: IDLE_CLOSE,
        runtime: Arc::clone(&runtime),
        decoders,
        decoder_params: Arc::new(|_| Vec::new()),
        volume: 1.0,
        rendered_buffer: DEFAULT_BUFFER,
        block_frames: DEFAULT_BLOCK_FRAMES,
    })
    .unwrap();
    let tap = engine.tap().expect("a device is open");

    let visualization = with_visualizers.then(|| {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .expect("a GPU, or a software one, is there to test with");
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: virtual_features(),
            required_limits: virtual_limits(),
            ..Default::default()
        }))
        .unwrap();
        let (host, channels) = VisualizationHost::start(Arc::clone(&runtime), device, queue);
        host.send(Command::Audio(Some(Box::new(TapAudio(tap.clone())))));
        host.send(Command::Surface(Some(SurfaceSize {
            width: 320,
            height: 200,
            scale: 1.0,
        })));
        (host, channels)
    });

    engine.play(TrackRequest {
        id: 1,
        path: file,
        subsong: 0,
        start_frame: 0,
    });

    let mut heard = Vec::new();
    let mut read_to = tap.frames_written();
    let mut ended = None;
    let started = Instant::now();
    let mut next_mode = 0;
    // What the tap holds is read a little at a time, well within its length.
    while ended.is_none_or(|ended: Instant| ended.elapsed() < Duration::from_millis(600)) {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "playback did not come to an end"
        );
        if ended.is_none() && engine.poll().contains(&EngineEvent::EndOfAudio) {
            ended = Some(Instant::now());
        }
        if let Some((host, channels)) = &visualization {
            // Another visualizer every third of a second.
            if started.elapsed() >= Duration::from_millis(330) * next_mode as u32 {
                let mode = MODES[next_mode % MODES.len()];
                host.send(Command::Select(Some(Box::new(spec(&runtime, mode)))));
                next_mode += 1;
            }
            // The user interface's part: frames are taken and their
            // textures handed back.
            for frame in channels.frames.try_iter() {
                let _ = channels.returns.send(frame.texture);
            }
        }
        let written = tap.frames_written();
        if written > read_to {
            let slice = tap
                .read_ending_at(written, (written - read_to) as usize)
                .expect("the tap still holds what was written since the last look");
            heard.extend(slice.samples);
            read_to = written;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let first = heard.iter().position(|sample| *sample != 0.0).unwrap_or(0);
    let last = heard.iter().rposition(|sample| *sample != 0.0).unwrap_or(0);
    heard[first..=last].to_vec()
}

// nornheim: SOFT-28/AC11, SOFT-29/AC10
#[test]
fn audio_delivered_is_the_same_with_visualizers_switched_and_misbehaving_as_with_none() {
    let reference = delivered(false);

    let with_visualizers = delivered(true);

    let differences = reference
        .iter()
        .zip(&with_visualizers)
        .filter(|(reference, heard)| reference != heard)
        .count();
    assert_eq!(
        (with_visualizers.len(), differences),
        (reference.len(), 0),
        "frames delivered, and samples that differ"
    );
}

#[test]
fn reference_run_delivers_about_the_whole_file() {
    let reference = delivered(false);

    // Two channels; a few frames at the ends may round to silence in a fade.
    let frames = reference.len() as u64 / 2;
    assert!(
        frames > 48_000 * SECONDS - 480 && frames <= 48_000 * SECONDS,
        "{frames} frames were delivered"
    );
}
