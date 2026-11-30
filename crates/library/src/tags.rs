//! Where tags and pictures come from: decoder plugins, opened for their
//! metadata only.

use std::fs::File;
use std::sync::{Arc, PoisonError, RwLock};

use softaux_plugin_host::decoder::{OpenConfig, ParamValue, PictureKind, SourceHint};
use softaux_plugin_host::decoders::Decoders;
use softaux_plugin_host::io::Source;
use softaux_plugin_host::sandbox::PluginRuntime;

use crate::metadata::SourceFacts;
use crate::track::TrackRef;

/// What a decoder returned for a file, before any of it is trusted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawMetadata {
    pub tags: Vec<(String, String)>,
    pub facts: SourceFacts,
}

/// An encoded picture stored in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPicture {
    pub front_cover: bool,
    pub data: Vec<u8>,
}

/// Reads tags and pictures. The Library reads them through this, so that
/// its scheduling and caching can be tested without plugins.
pub trait TagSource: Send + Sync {
    /// The tags of a track, or why they could not be read.
    fn metadata(&self, track: &TrackRef) -> Result<RawMetadata, String>;
    /// The pictures stored in a track's file.
    fn pictures(&self, track: &TrackRef) -> Result<Vec<RawPicture>, String>;
}

/// Gives the current parameter values of a decoder plugin, by plugin id.
pub type DecoderParams = Arc<dyn Fn(&str) -> Vec<ParamValue> + Send + Sync>;

/// Reads tags by opening the file with the decoder plugin chosen for it,
/// with `metadata-only` set. One instance is made per file and dropped
/// after; the file is not kept open.
pub struct DecoderTags {
    pub runtime: Arc<PluginRuntime>,
    pub decoders: Arc<RwLock<Decoders>>,
    pub params: DecoderParams,
}

impl DecoderTags {
    /// Opens the track's file for its metadata and passes the open decoder
    /// to `read`.
    fn with_open<T>(
        &self,
        track: &TrackRef,
        read: impl FnOnce(&mut softaux_plugin_host::decoders::OpenedSource) -> Result<T, String>,
    ) -> Result<T, String> {
        let hint = SourceHint {
            extension: track
                .path
                .extension()
                .and_then(|extension| extension.to_str())
                .map(str::to_lowercase),
            media_type: None,
        };
        let config = OpenConfig {
            // A decoder that synthesizes its audio renders nothing for a
            // metadata-only open; the format asked for does not matter.
            output_sample_rate: 48_000,
            output_channels: 2,
            subsong: track.subsong,
            metadata_only: true,
        };
        let decoders = self.decoders.read().unwrap_or_else(PoisonError::into_inner);
        let mut opened = decoders
            .open(
                &self.runtime,
                &|| Ok(Box::new(File::open(&track.path)?) as Box<dyn Source>),
                &hint,
                config,
                &|id| (self.params)(id),
            )
            .map_err(|error| error.to_string())?;
        read(&mut opened)
    }
}

impl TagSource for DecoderTags {
    fn metadata(&self, track: &TrackRef) -> Result<RawMetadata, String> {
        self.with_open(track, |opened| {
            let tags = opened
                .instance
                .metadata()
                .map_err(|error| error.to_string())?;
            let info = &opened.info;
            Ok(RawMetadata {
                tags: tags.into_iter().map(|tag| (tag.key, tag.value)).collect(),
                facts: SourceFacts {
                    sample_rate: info.sample_rate,
                    frames: info.frames,
                    format_name: info.format_name.clone(),
                    bits_per_sample: info.bits_per_sample,
                    bit_rate: info.bit_rate,
                    lossless: info.lossless,
                    subsongs: info.subsongs,
                },
            })
        })
    }

    fn pictures(&self, track: &TrackRef) -> Result<Vec<RawPicture>, String> {
        self.with_open(track, |opened| {
            let pictures = opened
                .instance
                .pictures()
                .map_err(|error| error.to_string())?;
            Ok(pictures
                .into_iter()
                .map(|picture| RawPicture {
                    front_cover: picture.kind == PictureKind::FrontCover,
                    data: picture.data,
                })
                .collect())
        })
    }
}
