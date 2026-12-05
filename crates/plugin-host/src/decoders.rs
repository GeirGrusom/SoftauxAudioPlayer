//! Opening a file with the right decoder.
//!
//! This joins the registry, which knows which decoder to ask, with the
//! compiled decoder plugins, which can be asked. Every probe and every open
//! file gets a decoder instance of its own, so a file that makes a decoder
//! fail affects that file only.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use wasmtime::component::Component;

use crate::catalog::{Origin, ValidatedPlugin};
use crate::decoder::{
    DecodeError, DecoderInstance, DecoderLimits, DecoderTimeLimits, OpenConfig, ParamValue,
    ProbeMatch, SourceHint, SourceInfo,
};
use crate::decoder_registry::{DecoderRegistry, RegisteredDecoder};
use crate::io::Source;
use crate::package::PackageLimits;
use crate::sandbox::{InstanceConfig, MemoryPolicy, PluginRuntime};

/// A decoder plugin that has been validated and compiled.
pub struct CompiledDecoder {
    pub plugin: ValidatedPlugin,
    pub origin: Origin,
    /// The package the plugin was loaded from, which its assets are read from.
    pub package: PathBuf,
    pub component: Component,
}

/// Why a file could not be opened.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum OpenError {
    #[error("no decoder plugin accepts this file")]
    NoDecoder,
    #[error("the file could not be read: {0}")]
    Source(String),
    #[error("decoder {decoder}: {error}")]
    Decoder { decoder: String, error: DecodeError },
}

/// A file opened by a decoder.
pub struct OpenedSource {
    /// The id of the decoder plugin that opened it.
    pub decoder: String,
    pub instance: DecoderInstance,
    pub info: SourceInfo,
}

/// The compiled decoder plugins and the rules for choosing among them.
pub struct Decoders {
    compiled: HashMap<String, CompiledDecoder>,
    pub registry: DecoderRegistry,
    pub memory: MemoryPolicy,
    pub package_limits: PackageLimits,
    pub limits: DecoderLimits,
    pub times: DecoderTimeLimits,
}

impl Decoders {
    /// The decoders among `compiled`. Plugins of other kinds are left out.
    pub fn new(compiled: Vec<CompiledDecoder>) -> Self {
        let registered: Vec<RegisteredDecoder> = compiled
            .iter()
            .filter_map(|decoder| RegisteredDecoder::of(&decoder.plugin, decoder.origin))
            .collect();
        let compiled = compiled
            .into_iter()
            .filter(|decoder| decoder.plugin.manifest.decoder.is_some())
            .map(|decoder| (decoder.plugin.manifest.id.clone(), decoder))
            .collect();
        Self {
            compiled,
            registry: DecoderRegistry::new(registered),
            memory: MemoryPolicy::default(),
            package_limits: PackageLimits::default(),
            limits: DecoderLimits::default(),
            times: DecoderTimeLimits::default(),
        }
    }

    fn instance(&self, runtime: &PluginRuntime, id: &str) -> Result<DecoderInstance, DecodeError> {
        let decoder = &self.compiled[id];
        let config = InstanceConfig::for_plugin(
            &decoder.plugin,
            decoder.package.clone(),
            &self.memory,
            &self.package_limits,
        );
        Ok(DecoderInstance::new(
            runtime,
            &decoder.component,
            config,
            self.limits.clone(),
            self.times.clone(),
        )?)
    }

    /// Opens a file with the decoder chosen for it.
    ///
    /// `open_source` opens the file anew each time it is called: once for
    /// every decoder that probes the file, and once for the decoder that is
    /// chosen. `params_of` gives the current parameter values of a decoder,
    /// by plugin id.
    pub fn open(
        &self,
        runtime: &PluginRuntime,
        open_source: &dyn Fn() -> std::io::Result<Box<dyn Source>>,
        hint: &SourceHint,
        config: OpenConfig,
        params_of: &dyn Fn(&str) -> Vec<ParamValue>,
    ) -> Result<OpenedSource, OpenError> {
        // A decoder that cannot be asked has not accepted the file. Why it
        // could not is kept for a decoder that lists the file's extension:
        // when no decoder takes the file, that is what went wrong with it,
        // and not that the file is of no format the player knows.
        let lists = |decoder: &RegisteredDecoder| {
            hint.extension.as_deref().is_some_and(|extension| {
                decoder
                    .extensions
                    .iter()
                    .any(|listed| listed.eq_ignore_ascii_case(extension))
            })
        };
        let unasked: RefCell<Option<OpenError>> = RefCell::new(None);
        let probe = |decoder: &RegisteredDecoder| -> ProbeMatch {
            let asked = match open_source() {
                Ok(source) => self
                    .instance(runtime, &decoder.id)
                    .and_then(|mut instance| instance.probe(source, hint))
                    .map_err(|error| OpenError::Decoder {
                        decoder: decoder.id.clone(),
                        error,
                    }),
                Err(error) => Err(OpenError::Source(error.to_string())),
            };
            asked.unwrap_or_else(|error| {
                if lists(decoder) {
                    unasked.borrow_mut().get_or_insert(error);
                }
                ProbeMatch::No
            })
        };
        let Some(chosen) = self.registry.choose(hint.extension.as_deref(), probe) else {
            return Err(unasked.into_inner().unwrap_or(OpenError::NoDecoder));
        };

        let failed = |error: DecodeError| OpenError::Decoder {
            decoder: chosen.id.clone(),
            error,
        };
        let source = open_source().map_err(|error| OpenError::Source(error.to_string()))?;
        let mut instance = self.instance(runtime, &chosen.id).map_err(failed)?;
        let info = instance
            .open(source, hint, config, &params_of(&chosen.id))
            .map_err(failed)?;
        Ok(OpenedSource {
            decoder: chosen.id.clone(),
            instance,
            info,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use softaux_test_fixtures::Fixture;
    use softaux_test_fixtures::model::{faulty_decoder, sxpcm, sxtone};
    use tempfile::TempDir;

    use super::*;
    use crate::catalog::load_package;
    use crate::decoder::PluginError;
    use crate::engine;
    use crate::package::PACKAGE_EXTENSION;

    const OUTPUT: OpenConfig = OpenConfig {
        output_sample_rate: 48_000,
        output_channels: 2,
        subsong: 0,
        metadata_only: false,
    };

    /// The fixture decoders, loaded from packages on disk and compiled.
    fn decoders(runtime: &PluginRuntime, directory: &TempDir) -> Decoders {
        let compiled = [
            Fixture::PcmDecoder,
            Fixture::ToneDecoder,
            Fixture::FaultyDecoder,
            Fixture::Gain,
        ]
        .into_iter()
        .map(|fixture| {
            let package = directory
                .path()
                .join(format!("{}.{PACKAGE_EXTENSION}", fixture.id()));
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
        Decoders::new(compiled)
    }

    fn open(
        decoders: &Decoders,
        runtime: &PluginRuntime,
        file: &[u8],
        extension: Option<&str>,
    ) -> Result<OpenedSource, OpenError> {
        let hint = SourceHint {
            extension: extension.map(str::to_owned),
            media_type: None,
        };
        decoders.open(
            runtime,
            &|| Ok(Box::new(Cursor::new(file.to_vec())) as Box<dyn Source>),
            &hint,
            OUTPUT,
            &|_| Vec::new(),
        )
    }

    fn pcm_file() -> Vec<u8> {
        let header = sxpcm::Header {
            sample_rate: 44_100,
            channels: 1,
            bits_per_sample: 16,
            frames: 3,
            tags: Vec::new(),
            picture: None,
        };
        sxpcm::write_file(&header, &[8192, 16384, -8192])
    }

    fn tone_file() -> Vec<u8> {
        sxtone::write_file(&[sxtone::Subsong {
            period_at_48k: 64,
            amplitude: 0.5,
        }])
    }

    fn runtime() -> PluginRuntime {
        PluginRuntime::new(engine::new().unwrap()).unwrap()
    }

    // nornheim: SOFT-9/AC2
    #[test]
    fn file_is_opened_by_the_decoder_that_lists_its_extension() {
        let (runtime, directory) = (runtime(), TempDir::new().unwrap());
        let decoders = decoders(&runtime, &directory);

        let opened = open(&decoders, &runtime, &pcm_file(), Some("sxpcm")).unwrap();

        assert_eq!(opened.decoder, Fixture::PcmDecoder.id());
    }

    // nornheim: SOFT-9/AC14
    #[test]
    fn opened_file_decodes_to_its_samples() {
        let (runtime, directory) = (runtime(), TempDir::new().unwrap());
        let decoders = decoders(&runtime, &directory);
        let mut opened = open(&decoders, &runtime, &pcm_file(), Some("sxpcm")).unwrap();

        assert_eq!(opened.instance.decode(1024), Ok(vec![0.25, 0.5, -0.25]));
    }

    // nornheim: SOFT-9/AC10
    #[test]
    fn file_with_an_extension_no_decoder_lists_is_opened_by_the_decoder_whose_probe_accepts_it() {
        let (runtime, directory) = (runtime(), TempDir::new().unwrap());
        let decoders = decoders(&runtime, &directory);

        let opened = open(&decoders, &runtime, &tone_file(), Some("bin")).unwrap();

        assert_eq!(opened.decoder, Fixture::ToneDecoder.id());
    }

    // nornheim: SOFT-9/AC10
    #[test]
    fn file_without_an_extension_is_opened_by_the_decoder_whose_probe_accepts_it() {
        let (runtime, directory) = (runtime(), TempDir::new().unwrap());
        let decoders = decoders(&runtime, &directory);

        let opened = open(&decoders, &runtime, &pcm_file(), None).unwrap();

        assert_eq!(opened.decoder, Fixture::PcmDecoder.id());
    }

    // nornheim: SOFT-9/AC2
    #[test]
    fn file_with_a_misleading_extension_is_opened_by_the_decoder_for_its_contents() {
        let (runtime, directory) = (runtime(), TempDir::new().unwrap());
        let decoders = decoders(&runtime, &directory);

        let opened = open(&decoders, &runtime, &tone_file(), Some("sxpcm")).unwrap();

        assert_eq!(opened.decoder, Fixture::ToneDecoder.id());
    }

    // nornheim: SOFT-9
    #[test]
    fn file_no_decoder_accepts_fails_as_no_decoder() {
        let (runtime, directory) = (runtime(), TempDir::new().unwrap());
        let decoders = decoders(&runtime, &directory);

        let result = open(&decoders, &runtime, b"just some text", Some("txt"));

        assert!(matches!(result, Err(OpenError::NoDecoder)));
    }

    // nornheim: SOFT-9
    #[test]
    fn file_that_cannot_be_read_for_the_decoder_listing_its_extension_fails_with_the_reason() {
        let (runtime, directory) = (runtime(), TempDir::new().unwrap());
        let decoders = decoders(&runtime, &directory);
        let hint = SourceHint {
            extension: Some("sxpcm".to_owned()),
            media_type: None,
        };

        let result = decoders.open(
            &runtime,
            &|| Err(std::io::Error::other("the disk is gone")),
            &hint,
            OUTPUT,
            &|_| Vec::new(),
        );

        assert_eq!(
            result.err(),
            Some(OpenError::Source("the disk is gone".into()))
        );
    }

    // nornheim: SOFT-9
    #[test]
    fn file_the_decoder_listing_its_extension_cannot_be_started_for_fails_naming_the_decoder() {
        let (runtime, directory) = (runtime(), TempDir::new().unwrap());
        let mut decoders = decoders(&runtime, &directory);
        // No memory at all: an instance of the decoder cannot be made.
        decoders.memory.decoder_cap_mib = 0;

        let result = open(&decoders, &runtime, &pcm_file(), Some("sxpcm"));

        assert!(matches!(
            result.err(),
            Some(OpenError::Decoder { decoder, .. }) if decoder == Fixture::PcmDecoder.id()
        ));
    }

    // nornheim: SOFT-9
    #[test]
    fn file_of_a_disabled_decoder_fails_as_no_decoder() {
        let (runtime, directory) = (runtime(), TempDir::new().unwrap());
        let mut decoders = decoders(&runtime, &directory);
        decoders
            .registry
            .set_enabled(Fixture::PcmDecoder.id(), false);

        let result = open(&decoders, &runtime, &pcm_file(), Some("sxpcm"));

        assert!(matches!(result, Err(OpenError::NoDecoder)));
    }

    // nornheim: SOFT-9
    #[test]
    fn open_that_the_chosen_decoder_refuses_fails_naming_the_decoder_and_its_error() {
        let (runtime, directory) = (runtime(), TempDir::new().unwrap());
        let decoders = decoders(&runtime, &directory);
        let hint = SourceHint {
            extension: Some(faulty_decoder::EXTENSION.to_owned()),
            media_type: None,
        };

        let result = decoders.open(
            &runtime,
            &|| Ok(Box::new(Cursor::new(Vec::new())) as Box<dyn Source>),
            &hint,
            OUTPUT,
            &|_| vec![ParamValue::Choice(faulty_decoder::Mode::OpenFails.choice())],
        );

        assert_eq!(
            result.err(),
            Some(OpenError::Decoder {
                decoder: Fixture::FaultyDecoder.id().to_owned(),
                error: DecodeError::Plugin(PluginError::BadData("fixture: open fails".into())),
            })
        );
    }

    // nornheim: SOFT-9/AC5
    #[test]
    fn extensions_supported_are_those_of_the_decoder_plugins() {
        let (runtime, directory) = (runtime(), TempDir::new().unwrap());
        let decoders = decoders(&runtime, &directory);

        let extensions: Vec<String> = decoders
            .registry
            .supported_extensions()
            .into_keys()
            .collect();

        assert_eq!(extensions, ["sxfault", "sxpcm", "sxtone"]);
    }
}
