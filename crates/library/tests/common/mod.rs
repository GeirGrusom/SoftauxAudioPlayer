//! The fixture decoder plugins, compiled, for tests that read real tags.
#![allow(dead_code, reason = "each test file uses its own part of this")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use softaux_library::tags::DecoderTags;
use softaux_plugin_host::catalog::{Origin, load_package};
use softaux_plugin_host::decoder::ParamValue;
use softaux_plugin_host::decoders::{CompiledDecoder, Decoders};
use softaux_plugin_host::engine;
use softaux_plugin_host::package::{PACKAGE_EXTENSION, PackageLimits};
use softaux_plugin_host::sandbox::PluginRuntime;
use softaux_test_fixtures::Fixture;
use softaux_test_fixtures::model::{faulty_decoder, sxpcm};
use wasmtime::component::Component;

/// The PCM and the faulty fixture decoders, loaded from packages written to
/// `directory`.
pub fn decoder_tags(directory: &Path) -> DecoderTags {
    let runtime = Arc::new(PluginRuntime::new(engine::new().unwrap()).unwrap());
    let compiled = [Fixture::PcmDecoder, Fixture::FaultyDecoder]
        .into_iter()
        .map(|fixture| {
            let package = directory.join(format!("{}.{PACKAGE_EXTENSION}", fixture.id()));
            std::fs::write(&package, fixture.package()).unwrap();
            let (plugin, component) = load_package(&package, &PackageLimits::default()).unwrap();
            CompiledDecoder {
                plugin,
                origin: Origin::Installed,
                package,
                component: Component::new(runtime.engine(), component).unwrap(),
            }
        })
        .collect();
    DecoderTags {
        runtime,
        decoders: Arc::new(RwLock::new(Decoders::new(compiled))),
        // The faulty decoder is told to fail when it opens a file.
        params: Arc::new(|id| {
            if id == Fixture::FaultyDecoder.id() {
                vec![
                    ParamValue::Choice(faulty_decoder::Mode::OpenFails.choice()),
                    ParamValue::Integer(0),
                    ParamValue::Integer(0),
                ]
            } else {
                Vec::new()
            }
        }),
    }
}

/// Writes a one-second PCM fixture file with these tags and this picture.
pub fn pcm_file(path: &Path, tags: &[(&str, &str)], picture: Option<Vec<u8>>) -> PathBuf {
    let header = sxpcm::Header {
        sample_rate: 8_000,
        channels: 1,
        bits_per_sample: 16,
        frames: 8_000,
        tags: tags
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect(),
        picture: picture.map(|data| sxpcm::Picture {
            media_type: "image/png".into(),
            data,
        }),
    };
    std::fs::write(path, sxpcm::write_file(&header, &vec![0; 8_000])).unwrap();
    path.to_owned()
}
