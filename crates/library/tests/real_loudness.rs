//! The loudness measured of real files, through the decoders the player is
//! bundled with, against what `ffmpeg` measures of them.
//!
//! The files are the listener's own, so the test is ignored unless asked
//! for, with the files named in `LOUDNESS_FILES` with a colon between them
//! (a semicolon on Windows):
//!
//! ```text
//! ci/fetch-plugins.sh
//! LOUDNESS_FILES=a.flac:b.mp3 cargo test --release -p softaux-library \
//!     --test real_loudness -- --ignored --nocapture
//! ```
//!
//! It also prints how long each took.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use softaux_library::TrackRef;
use softaux_library::measure::{AudioSource, DecoderAudio};
use softaux_loudness::Meter;
use softaux_plugin_host::catalog::{Origin, load_package};
use softaux_plugin_host::decoders::{CompiledDecoder, Decoders};
use softaux_plugin_host::engine;
use softaux_plugin_host::package::PackageLimits;
use softaux_plugin_host::sandbox::PluginRuntime;
use wasmtime::component::Component;

/// The FLAC and MP3 decoders the player is bundled with.
fn bundled_decoders() -> DecoderAudio {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bundled-plugins");
    let runtime = Arc::new(PluginRuntime::new(engine::new().unwrap()).unwrap());
    let compiled = std::fs::read_dir(directory)
        .expect("the bundled plugins are there: run ci/fetch-plugins.sh")
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            name.starts_with("flac-decoder") || name.starts_with("mp3-decoder")
        })
        .map(|package| {
            let (plugin, component) = load_package(&package, &PackageLimits::default()).unwrap();
            CompiledDecoder {
                plugin,
                origin: Origin::Bundled,
                package,
                component: Component::new(runtime.engine(), component).unwrap(),
            }
        })
        .collect();
    DecoderAudio {
        runtime,
        decoders: Arc::new(RwLock::new(Decoders::new(compiled))),
        params: Arc::new(|_| Vec::new()),
    }
}

/// The integrated loudness `ffmpeg` finds, which it gives to a tenth.
fn by_ffmpeg(file: &Path) -> f64 {
    let output = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-i"])
        .arg(file)
        .args(["-map", "0:a:0", "-af"])
        .arg("ebur128=framelog=quiet:dualmono=true")
        .args(["-f", "null", "-"])
        .output()
        .expect("ffmpeg is installed");
    let text = String::from_utf8_lossy(&output.stderr);
    text.rsplit("I:")
        .next()
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| panic!("ffmpeg gave no loudness: {text}"))
}

// nornheim: SOFT-104, SOFT-107/AC10
#[test]
#[ignore = "needs real files, named in LOUDNESS_FILES, the bundled plugins and ffmpeg"]
fn real_files_measure_within_a_tenth_of_a_loudness_unit_of_what_ffmpeg_finds() {
    let files: Vec<PathBuf> =
        std::env::split_paths(&std::env::var_os("LOUDNESS_FILES").expect("LOUDNESS_FILES is set"))
            .collect();
    let audio = bundled_decoders();

    let mut furthest: f64 = 0.0;
    for file in &files {
        let started = Instant::now();
        let mut meter = None;
        let mut seconds = 0.0;
        audio
            .decode(&TrackRef::file(file), &mut |audio| {
                seconds +=
                    (audio.block.len() / audio.channels) as f64 / f64::from(audio.sample_rate);
                meter
                    .get_or_insert_with(|| Meter::new(audio.sample_rate, audio.channels))
                    .push(audio.block);
                true
            })
            .unwrap();
        let loudness = meter.unwrap().finish().loudness.unwrap();
        let took = started.elapsed();
        let theirs = by_ffmpeg(file);
        println!(
            "{loudness:7.2} LUFS, ffmpeg {theirs:5.1}: {seconds:.0} s of audio in {took:.2?}, \
             {:.0} times real time",
            seconds / took.as_secs_f64()
        );
        furthest = furthest.max((loudness - theirs).abs());
    }

    // What ffmpeg gives is rounded to a tenth, which is up to 0.05 more.
    assert!(
        furthest <= 0.15,
        "a file is {furthest:.2} LU from what ffmpeg finds"
    );
}
