//! Fixture decoder for SXPCM, the uncompressed test format defined in
//! `softaux_fixture_model::sxpcm`. It reports tags and a picture, knows its
//! length and seeks exactly.

use std::cell::RefCell;

use bindings::exports::softaux::plugin::decoder::{
    Guest, OpenConfig, Picture, PictureKind, ProbeMatch, SourceHint, SourceInfo, Tag,
};
use bindings::softaux::plugin::io::InputStream;
use bindings::softaux::plugin::types::{ParamValue, PluginError};
use softaux_fixture_model::sxpcm::{self, Header, ParseError};

/// How much of the file is read at first to find the header.
const HEADER_CHUNK: u32 = 64 * 1024;

struct Source {
    input: InputStream,
    header: Header,
    data_offset: u64,
    /// The frame the next `decode` starts at.
    position: u64,
}

thread_local! {
    static SOURCE: RefCell<Option<Source>> = const { RefCell::new(None) };
}

fn failed(error: bindings::softaux::plugin::io::IoError) -> PluginError {
    PluginError::Failed(format!("reading the file failed: {error:?}"))
}

/// Reads until `bytes` holds `length` bytes or the file ends.
fn read_up_to(input: &InputStream, length: usize) -> Result<Vec<u8>, PluginError> {
    let mut bytes = Vec::with_capacity(length);
    while bytes.len() < length {
        let chunk = input.read((length - bytes.len()) as u32).map_err(failed)?;
        if chunk.is_empty() {
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Reads the header, reading more of the file for as long as it is incomplete.
fn read_header(input: &InputStream) -> Result<(Header, u64), PluginError> {
    let size = input.size();
    let mut length = u64::from(HEADER_CHUNK).min(size);
    loop {
        input.seek(0).map_err(failed)?;
        let bytes = read_up_to(input, length as usize)?;
        match sxpcm::parse_header(&bytes) {
            Ok(parsed) => return Ok(parsed),
            Err(ParseError::Truncated) if length < size => length = (length * 2).min(size),
            Err(ParseError::Truncated) => {
                return Err(PluginError::BadData("the header is cut short".into()));
            }
            Err(ParseError::NotSxpcm) => {
                return Err(PluginError::Unsupported("not an SXPCM file".into()));
            }
            Err(ParseError::Invalid(reason)) => return Err(PluginError::BadData(reason.into())),
        }
    }
}

struct Plugin;

impl Guest for Plugin {
    fn probe(input: &InputStream, _hint: SourceHint) -> ProbeMatch {
        match input.read(sxpcm::MAGIC.len() as u32) {
            Ok(start) if start == sxpcm::MAGIC => ProbeMatch::Certain,
            _ => ProbeMatch::No,
        }
    }

    fn open(
        input: InputStream,
        _hint: SourceHint,
        _config: OpenConfig,
        _params: Vec<ParamValue>,
    ) -> Result<SourceInfo, PluginError> {
        let (header, data_offset) = read_header(&input)?;
        input.seek(data_offset).map_err(failed)?;

        let info = SourceInfo {
            sample_rate: header.sample_rate,
            channels: u32::from(header.channels),
            frames: Some(header.frames),
            seekable: true,
            subsongs: 1,
            format_name: "SXPCM".into(),
            bits_per_sample: Some(u32::from(header.bits_per_sample)),
            bit_rate: Some(
                header.sample_rate * u32::from(header.channels) * u32::from(header.bits_per_sample),
            ),
            lossless: true,
        };
        SOURCE.set(Some(Source {
            input,
            header,
            data_offset,
            position: 0,
        }));
        Ok(info)
    }

    fn metadata() -> Vec<Tag> {
        SOURCE.with_borrow(|source| {
            source
                .iter()
                .flat_map(|source| &source.header.tags)
                .map(|(key, value)| Tag {
                    key: key.clone(),
                    value: value.clone(),
                })
                .collect()
        })
    }

    fn pictures() -> Vec<Picture> {
        SOURCE.with_borrow(|source| {
            source
                .iter()
                .filter_map(|source| source.header.picture.as_ref())
                .map(|picture| Picture {
                    kind: PictureKind::FrontCover,
                    media_type: picture.media_type.clone(),
                    data: picture.data.clone(),
                })
                .collect()
        })
    }

    fn decode(max_frames: u32) -> Result<Vec<f32>, PluginError> {
        SOURCE.with_borrow_mut(|source| {
            let source = source
                .as_mut()
                .ok_or_else(|| PluginError::Failed("not open".into()))?;
            let frames = u64::from(max_frames).min(source.header.frames - source.position);
            let wanted = (frames * source.header.bytes_per_frame()) as usize;
            let bytes = read_up_to(&source.input, wanted)?;
            if bytes.len() < wanted {
                return Err(PluginError::BadData(
                    "the file ends before the length its header states".into(),
                ));
            }
            source.position += frames;
            Ok(sxpcm::deinterleave_to_f32(
                &bytes,
                source.header.channels,
                source.header.bits_per_sample,
            ))
        })
    }

    fn seek(frame: u64) -> Result<u64, PluginError> {
        SOURCE.with_borrow_mut(|source| {
            let source = source
                .as_mut()
                .ok_or_else(|| PluginError::Failed("not open".into()))?;
            let frame = frame.min(source.header.frames);
            source
                .input
                .seek(source.data_offset + frame * source.header.bytes_per_frame())
                .map_err(failed)?;
            source.position = frame;
            Ok(frame)
        })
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
