//! A background tag scan while a track plays: the decoder's margin.
//!
//! Reading tags makes a decoder instance per file and reads the disk, as
//! the decode thread does. The design limits tag reads to a few at a time
//! so that playback does not notice. This measures that it does not.

use std::sync::mpsc;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use softaux_audio_engine::decode::TrackRequest;
use softaux_audio_engine::engine::{Engine, EngineConfig};
use softaux_audio_engine::output::DEFAULT_BUFFER;
use softaux_audio_engine::output_device::IDLE_CLOSE;
use softaux_audio_engine::render::DEFAULT_BLOCK_FRAMES;
use softaux_library::TrackRef;
use softaux_library::reading::{Priority, ReadEvent, Reader, WORKERS};
use softaux_library::tags::{DecoderTags, TagSource};
use softaux_platform::audio_device::{DeviceChoice, null_host};
use softaux_player::plugins::{self, PluginPaths};
use softaux_plugin_host::engine as wasm_engine;
use softaux_plugin_host::package::PACKAGE_EXTENSION;
use softaux_plugin_host::sandbox::PluginRuntime;
use softaux_test_fixtures::Fixture;
use softaux_test_fixtures::model::sxpcm;
use tempfile::TempDir;

/// How many files have their tags read while the track plays.
const FILES: usize = 3_000;

/// The decoded audio the render thread is to have waiting at every moment
/// of the scan: half a second, of the two seconds the buffer holds.
const MARGIN_FRAMES: u64 = 24_000;

fn pcm(path: &std::path::Path, seconds: u64, title: &str) {
    let header = sxpcm::Header {
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: 16,
        frames: 48_000 * seconds,
        tags: vec![("title".into(), title.into())],
        picture: None,
    };
    let samples = vec![0; (header.frames * 2) as usize];
    std::fs::write(path, sxpcm::write_file(&header, &samples)).unwrap();
}

// nornheim: SOFT-25/AC13
#[test]
fn decoded_audio_stays_above_half_a_second_while_three_thousand_files_have_their_tags_read() {
    let directory = TempDir::new().unwrap();
    let plugin_directory = directory.path().join("plugins");
    std::fs::create_dir(&plugin_directory).unwrap();
    std::fs::write(
        plugin_directory.join(format!("pcm.{PACKAGE_EXTENSION}")),
        Fixture::PcmDecoder.package(),
    )
    .unwrap();
    let playing = directory.path().join("playing.sxpcm");
    pcm(&playing, 30, "Playing");
    let scanned: Vec<TrackRef> = (0..FILES)
        .map(|number| {
            let path = directory.path().join(format!("{number}.sxpcm"));
            // Short files: it is the opening that is measured.
            let header = sxpcm::Header {
                sample_rate: 8_000,
                channels: 1,
                bits_per_sample: 16,
                frames: 80,
                tags: vec![("title".into(), format!("Track {number}"))],
                picture: None,
            };
            std::fs::write(&path, sxpcm::write_file(&header, &[0; 80])).unwrap();
            TrackRef::file(path)
        })
        .collect();

    let runtime = Arc::new(PluginRuntime::new(wasm_engine::new().unwrap()).unwrap());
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
        decoders: Arc::clone(&decoders),
        decoder_params: Arc::new(|_| Vec::new()),
        volume: 1.0,
        rendered_buffer: DEFAULT_BUFFER,
        block_frames: DEFAULT_BLOCK_FRAMES,
    })
    .unwrap();

    engine.play(TrackRequest {
        id: 1,
        path: playing,
        subsong: 0,
        start_frame: 0,
    });
    // The scan starts once playback has settled with its buffer filled.
    let settled = Instant::now() + Duration::from_secs(20);
    while engine.decoded_frames() < 2 * MARGIN_FRAMES {
        assert!(Instant::now() < settled, "playback did not start");
        engine.poll();
        std::thread::sleep(Duration::from_millis(5));
    }

    let (sender, events) = mpsc::channel();
    let sender = Mutex::new(sender);
    let reader = Reader::start(
        Arc::new(DecoderTags {
            runtime,
            decoders,
            params: Arc::new(|_| Vec::new()),
        }) as Arc<dyn TagSource>,
        move |event| {
            let _ = sender.lock().unwrap().send(event);
        },
        WORKERS,
        FILES,
        None,
    );
    for (ticket, track) in scanned.into_iter().enumerate() {
        reader.request_metadata(ticket as u64, track, Priority::Background);
    }

    let mut lowest = u64::MAX;
    let mut read = 0;
    while read < FILES {
        while let Ok(event) = events.try_recv() {
            if let ReadEvent::Metadata { result, .. } = event {
                result.unwrap();
                read += 1;
            }
        }
        engine.poll();
        lowest = lowest.min(engine.decoded_frames());
        std::thread::sleep(Duration::from_millis(2));
    }

    assert!(
        lowest >= MARGIN_FRAMES,
        "the decoded audio waiting fell to {lowest} frames during the scan"
    );
}
