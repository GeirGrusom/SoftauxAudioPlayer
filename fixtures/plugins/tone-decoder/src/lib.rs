//! Fixture decoder that synthesizes its audio, standing in for players of
//! formats such as MIDI files and tracker modules. It renders at the rate and
//! channel count the host asks for, has no length, cannot seek, and its files
//! hold several subsongs. The format and the waveform are defined in
//! `softaux_fixture_model::sxtone`.

use std::cell::Cell;

use bindings::exports::softaux::plugin::decoder::{
    Guest, OpenConfig, Picture, ProbeMatch, SourceHint, SourceInfo, Tag,
};
use bindings::softaux::plugin::io::InputStream;
use bindings::softaux::plugin::types::{ParamValue, PluginError};
use softaux_fixture_model::sxtone::{self, Subsong};

/// More than any SXTONE file can be: the magic, a count, and 255 subsongs.
const MAX_FILE_BYTES: u32 = 4096;

#[derive(Clone, Copy)]
struct Source {
    subsong: Subsong,
    sample_rate: u32,
    channels: u32,
    /// The frame the next `decode` starts at.
    position: u64,
}

thread_local! {
    static SOURCE: Cell<Option<Source>> = const { Cell::new(None) };
}

struct Plugin;

impl Guest for Plugin {
    fn probe(input: &InputStream, _hint: SourceHint) -> ProbeMatch {
        match input.read(sxtone::MAGIC.len() as u32) {
            Ok(start) if start == sxtone::MAGIC => ProbeMatch::Certain,
            _ => ProbeMatch::No,
        }
    }

    fn open(
        input: InputStream,
        _hint: SourceHint,
        config: OpenConfig,
        _params: Vec<ParamValue>,
    ) -> Result<SourceInfo, PluginError> {
        let bytes = input
            .read(MAX_FILE_BYTES)
            .map_err(|error| PluginError::Failed(format!("reading the file failed: {error:?}")))?;
        let subsongs = sxtone::parse(&bytes).map_err(|error| match error {
            sxtone::ParseError::NotSxtone => PluginError::Unsupported("not an SXTONE file".into()),
            sxtone::ParseError::Truncated => PluginError::BadData("the file is cut short".into()),
            sxtone::ParseError::Invalid(reason) => PluginError::BadData(reason.into()),
        })?;
        let subsong = *subsongs.get(config.subsong as usize).ok_or_else(|| {
            PluginError::Unsupported(format!(
                "subsong {} of {} does not exist",
                config.subsong,
                subsongs.len()
            ))
        })?;
        if config.output_sample_rate == 0 || config.output_channels == 0 {
            return Err(PluginError::Unsupported("no output format given".into()));
        }

        SOURCE.set(Some(Source {
            subsong,
            sample_rate: config.output_sample_rate,
            channels: config.output_channels,
            position: 0,
        }));
        Ok(SourceInfo {
            sample_rate: config.output_sample_rate,
            channels: config.output_channels,
            frames: None,
            seekable: false,
            subsongs: subsongs.len() as u32,
            format_name: "SXTONE".into(),
            bits_per_sample: None,
            bit_rate: None,
            lossless: false,
        })
    }

    fn metadata() -> Vec<Tag> {
        Vec::new()
    }

    fn pictures() -> Vec<Picture> {
        Vec::new()
    }

    fn decode(max_frames: u32) -> Result<Vec<f32>, PluginError> {
        let mut source = SOURCE
            .get()
            .ok_or_else(|| PluginError::Failed("not open".into()))?;
        let block = sxtone::render(
            source.subsong,
            source.sample_rate,
            source.channels,
            source.position,
            max_frames as usize,
        );
        source.position += u64::from(max_frames);
        SOURCE.set(Some(source));
        Ok(block)
    }

    fn seek(_frame: u64) -> Result<u64, PluginError> {
        Err(PluginError::Unsupported("this source cannot seek".into()))
    }

    fn set_param(_param: u32, _value: ParamValue) {}
}

/// The bindings `wit-bindgen` generates for this plugin's world.
mod bindings {
    #![allow(
        unsafe_code,
        clippy::undocumented_unsafe_blocks,
        clippy::missing_safety_doc,
        reason = "generated code that crosses the component boundary, where values are passed as raw pointers and lengths"
    )]

    wit_bindgen::generate!({
    path: "../../../wit",
    world: "decoder-plugin",
    });

    use super::Plugin;

    export!(Plugin);
}
