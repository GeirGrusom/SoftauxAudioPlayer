//! One decoder plugin instance: a sandbox around one open file.
//!
//! Everything the plugin returns is checked before it leaves this module.
//! Blocks must have the shape the plugin declared, samples that are not finite
//! are replaced with silence and counted, and tags, pictures and descriptive
//! text are cut to limits.

use std::time::{Duration, Instant};

use wasmtime::component::Component;

use crate::bindings::decoder_plugin::DecoderPlugin;
pub use crate::bindings::decoder_plugin::exports::softaux::plugin::decoder::{
    OpenConfig, Picture, PictureKind, ProbeMatch, SourceHint, SourceInfo, Tag,
};
pub use crate::bindings::types::{ParamValue, PluginError};
use crate::host_state::Phase;
use crate::io::{InputStream, Source};
use crate::sandbox::{Failure, InstanceConfig, PluginRuntime, Sandbox};

/// Limits on what a decoder may return and read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoderLimits {
    /// Bytes `probe` may read from the file.
    pub probe_bytes: u64,
    pub max_sample_rate: u32,
    pub max_channels: u32,
    /// Characters kept of a format name or a tag key.
    pub name_chars: usize,
    /// Tags kept per file.
    pub tags: usize,
    /// Characters kept of a tag value.
    pub tag_value_chars: usize,
    /// Pictures kept per file.
    pub pictures: usize,
    /// A picture larger than this is dropped.
    pub picture_bytes: usize,
}

impl Default for DecoderLimits {
    fn default() -> Self {
        Self {
            probe_bytes: 64 * 1024,
            max_sample_rate: 768_000,
            max_channels: 32,
            name_chars: 128,
            tags: 1024,
            tag_value_chars: 64 * 1024,
            pictures: 16,
            picture_bytes: 16 * 1024 * 1024,
        }
    }
}

/// How long each decoder call may take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoderTimeLimits {
    pub probe: Duration,
    pub open: Duration,
    pub metadata: Duration,
    pub decode: Duration,
    pub seek: Duration,
}

impl Default for DecoderTimeLimits {
    fn default() -> Self {
        Self {
            probe: Duration::from_millis(500),
            open: Duration::from_secs(5),
            metadata: Duration::from_secs(2),
            decode: Duration::from_secs(2),
            seek: Duration::from_secs(5),
        }
    }
}

/// Why a decoder call did not give a usable result.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DecodeError {
    /// The plugin reported an error. The instance is still usable.
    #[error("the decoder reported: {0:?}")]
    Plugin(PluginError),
    /// The plugin returned a block that does not fit what it declared.
    #[error(
        "the decoder returned {samples} samples for {channels} channels when asked for at most {max_frames} frames"
    )]
    MalformedBlock {
        samples: usize,
        channels: u32,
        max_frames: u32,
    },
    /// `open` described a source the player cannot play.
    #[error("the decoder described an unusable source: {0}")]
    InvalidInfo(String),
    /// A call was made before `open` succeeded.
    #[error("the decoder has no open file")]
    NotOpen,
    /// The file could not be read by the host.
    #[error("the file could not be read: {0}")]
    Source(String),
    /// The instance failed and is no longer usable.
    #[error(transparent)]
    Failed(#[from] Failure),
}

fn cut(text: String, chars: usize) -> String {
    if text.chars().count() <= chars {
        text
    } else {
        text.chars().take(chars).collect()
    }
}

/// A decoder plugin instance.
pub struct DecoderInstance {
    sandbox: Sandbox,
    plugin: DecoderPlugin,
    limits: DecoderLimits,
    times: DecoderTimeLimits,
    /// The channel count the plugin declared at `open`.
    channels: Option<u32>,
    sanitized_samples: u64,
    dropped_pictures: u64,
}

impl DecoderInstance {
    /// Creates an instance of the decoder `component`.
    pub fn new(
        runtime: &PluginRuntime,
        component: &Component,
        config: InstanceConfig,
        limits: DecoderLimits,
        times: DecoderTimeLimits,
    ) -> Result<Self, Failure> {
        let mut sandbox = runtime.instantiate(component, config)?;
        let instance = *sandbox.instance();
        let plugin = DecoderPlugin::new(sandbox.store_mut(), &instance)
            .map_err(|error| Failure::Instantiation(format!("{error:#}")))?;
        Ok(Self {
            sandbox,
            plugin,
            limits,
            times,
            channels: None,
            sanitized_samples: 0,
            dropped_pictures: 0,
        })
    }

    /// Asks the plugin whether `source` is a file it can decode. The plugin
    /// may read only the start of the file.
    pub fn probe(
        &mut self,
        source: Box<dyn Source>,
        hint: &SourceHint,
    ) -> Result<ProbeMatch, DecodeError> {
        let stream = InputStream::limited(source, self.limits.probe_bytes)
            .map_err(|error| DecodeError::Source(error.to_string()))?;
        let plugin = &self.plugin;
        Ok(self
            .sandbox
            .call(Phase::Running, self.times.probe, |store, _| {
                let stream = store.data_mut().table.push(stream)?;
                let lent = wasmtime::component::Resource::new_borrow(stream.rep());
                let answer = plugin
                    .softaux_plugin_decoder()
                    .call_probe(&mut *store, lent, hint);
                // The stream was lent for the call; the host closes it afterwards.
                store.data_mut().table.delete(stream)?;
                answer
            })?)
    }

    /// Opens `source`. The stream belongs to the plugin from here on.
    pub fn open(
        &mut self,
        source: Box<dyn Source>,
        hint: &SourceHint,
        config: OpenConfig,
        params: &[ParamValue],
    ) -> Result<SourceInfo, DecodeError> {
        let stream =
            InputStream::new(source).map_err(|error| DecodeError::Source(error.to_string()))?;
        let plugin = &self.plugin;
        let mut info = self
            .sandbox
            .call(Phase::Setup, self.times.open, |store, _| {
                let stream = store.data_mut().table.push(stream)?;
                plugin
                    .softaux_plugin_decoder()
                    .call_open(store, stream, hint, config, params)
            })?
            .map_err(DecodeError::Plugin)?;

        if info.sample_rate == 0 || info.sample_rate > self.limits.max_sample_rate {
            return Err(DecodeError::InvalidInfo(format!(
                "a sample rate of {} Hz",
                info.sample_rate
            )));
        }
        if info.channels == 0 || info.channels > self.limits.max_channels {
            return Err(DecodeError::InvalidInfo(format!(
                "{} channels",
                info.channels
            )));
        }
        if info.subsongs == 0 {
            return Err(DecodeError::InvalidInfo("no subsongs".into()));
        }
        info.format_name = cut(info.format_name, self.limits.name_chars);
        self.channels = Some(info.channels);
        Ok(info)
    }

    /// The file's tags, with keys and values cut to their limits and no more
    /// tags than the limit.
    pub fn metadata(&mut self) -> Result<Vec<Tag>, DecodeError> {
        self.channels.ok_or(DecodeError::NotOpen)?;
        let plugin = &self.plugin;
        let tags = self
            .sandbox
            .call(Phase::Running, self.times.metadata, |store, _| {
                plugin.softaux_plugin_decoder().call_metadata(store)
            })?;
        let limits = &self.limits;
        Ok(tags
            .into_iter()
            .take(limits.tags)
            .map(|tag| Tag {
                key: cut(tag.key, limits.name_chars),
                value: cut(tag.value, limits.tag_value_chars),
            })
            .collect())
    }

    /// The file's embedded pictures. Pictures over the size limit are dropped
    /// and counted.
    pub fn pictures(&mut self) -> Result<Vec<Picture>, DecodeError> {
        self.channels.ok_or(DecodeError::NotOpen)?;
        let plugin = &self.plugin;
        let pictures = self
            .sandbox
            .call(Phase::Running, self.times.metadata, |store, _| {
                plugin.softaux_plugin_decoder().call_pictures(store)
            })?;
        let offered = pictures.len();
        let kept: Vec<Picture> = pictures
            .into_iter()
            .filter(|picture| picture.data.len() <= self.limits.picture_bytes)
            .take(self.limits.pictures)
            .map(|picture| Picture {
                media_type: cut(picture.media_type, self.limits.name_chars),
                ..picture
            })
            .collect();
        self.dropped_pictures += (offered - kept.len()) as u64;
        Ok(kept)
    }

    /// Decodes up to `max_frames` frames. The result holds whole frames,
    /// channel after channel, and every sample in it is finite. An empty
    /// result means the end of the source.
    pub fn decode(&mut self, max_frames: u32) -> Result<Vec<f32>, DecodeError> {
        let channels = self.channels.ok_or(DecodeError::NotOpen)?;
        let plugin = &self.plugin;
        let start = Instant::now();
        let result = self
            .sandbox
            .call(Phase::Running, self.times.decode, |store, _| {
                plugin
                    .softaux_plugin_decoder()
                    .call_decode(store, max_frames)
            });
        self.sandbox.diagnostics().record_call(start.elapsed());
        let mut block = result?.map_err(DecodeError::Plugin)?;

        let whole_frames = block.len() % channels as usize == 0;
        if !whole_frames || block.len() / channels as usize > max_frames as usize {
            return Err(DecodeError::MalformedBlock {
                samples: block.len(),
                channels,
                max_frames,
            });
        }
        let mut sanitized = 0;
        for sample in block.iter_mut().filter(|sample| !sample.is_finite()) {
            *sample = 0.0;
            sanitized += 1;
        }
        self.sanitized_samples += sanitized;
        self.sandbox
            .diagnostics()
            .count_sanitized_samples(sanitized);
        Ok(block)
    }

    /// Repositions the source and returns the frame the next `decode` starts
    /// at.
    pub fn seek(&mut self, frame: u64) -> Result<u64, DecodeError> {
        self.channels.ok_or(DecodeError::NotOpen)?;
        let plugin = &self.plugin;
        self.sandbox
            .call(Phase::Running, self.times.seek, |store, _| {
                plugin.softaux_plugin_decoder().call_seek(store, frame)
            })?
            .map_err(DecodeError::Plugin)
    }

    /// Passes a changed parameter value to the plugin.
    pub fn set_param(&mut self, param: u32, value: ParamValue) -> Result<(), DecodeError> {
        let plugin = &self.plugin;
        Ok(self
            .sandbox
            .call(Phase::Running, self.times.metadata, |store, _| {
                plugin
                    .softaux_plugin_decoder()
                    .call_set_param(store, param, value)
            })?)
    }

    /// Samples that were not finite and were replaced with silence.
    pub fn sanitized_samples(&self) -> u64 {
        self.sanitized_samples
    }

    /// Pictures that were dropped for being over the size limit or the count.
    pub fn dropped_pictures(&self) -> u64 {
        self.dropped_pictures
    }

    /// The sandbox, for diagnostics.
    pub fn sandbox(&self) -> &Sandbox {
        &self.sandbox
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use softaux_test_fixtures::Fixture;
    use softaux_test_fixtures::model::{faulty_decoder, sxpcm, sxtone};

    use super::*;
    use crate::engine;
    use crate::host_state::Assets;
    use crate::manifest::PluginKind;

    const OUTPUT: OpenConfig = OpenConfig {
        output_sample_rate: 48_000,
        output_channels: 2,
        subsong: 0,
        metadata_only: false,
    };

    fn runtime() -> PluginRuntime {
        PluginRuntime::new(engine::new().unwrap()).unwrap()
    }

    fn instance_with(
        runtime: &PluginRuntime,
        fixture: Fixture,
        limits: DecoderLimits,
    ) -> DecoderInstance {
        let component = Component::new(runtime.engine(), fixture.component()).unwrap();
        DecoderInstance::new(
            runtime,
            &component,
            InstanceConfig {
                kind: PluginKind::Decoder,
                plugin: None,
                memory_ceiling: 64 * 1024 * 1024,
                assets: Assets::none(),
            },
            limits,
            DecoderTimeLimits::default(),
        )
        .unwrap()
    }

    fn instance(runtime: &PluginRuntime, fixture: Fixture) -> DecoderInstance {
        instance_with(runtime, fixture, DecoderLimits::default())
    }

    fn source(bytes: Vec<u8>) -> Box<dyn Source> {
        Box::new(Cursor::new(bytes))
    }

    fn hint(extension: &str) -> SourceHint {
        SourceHint {
            extension: Some(extension.to_owned()),
            media_type: None,
        }
    }

    /// Four frames of stereo, 16 bits: left counts up, right counts down.
    const SAMPLES: [i32; 8] = [100, -100, 200, -200, 300, -300, 400, -400];

    fn pcm_header() -> sxpcm::Header {
        sxpcm::Header {
            sample_rate: 44_100,
            channels: 2,
            bits_per_sample: 16,
            frames: 4,
            tags: vec![
                ("title".into(), "Blue".into()),
                ("artist".into(), "Ada".into()),
            ],
            picture: Some(sxpcm::Picture {
                media_type: "image/png".into(),
                data: vec![1, 2, 3],
            }),
        }
    }

    fn pcm_file() -> Vec<u8> {
        sxpcm::write_file(&pcm_header(), &SAMPLES)
    }

    fn planar(samples: &[i32]) -> Vec<f32> {
        let frames = samples.len() / 2;
        (0..2)
            .flat_map(|channel| (0..frames).map(move |frame| samples[frame * 2 + channel]))
            .map(|sample| sxpcm::sample_to_f32(sample, 16))
            .collect()
    }

    fn open_pcm(runtime: &PluginRuntime) -> DecoderInstance {
        let mut decoder = instance(runtime, Fixture::PcmDecoder);
        decoder
            .open(source(pcm_file()), &hint("sxpcm"), OUTPUT, &[])
            .unwrap();
        decoder
    }

    fn faulty(
        runtime: &PluginRuntime,
        mode: faulty_decoder::Mode,
        good_frames: i32,
    ) -> DecoderInstance {
        let mut decoder = instance(runtime, Fixture::FaultyDecoder);
        decoder
            .open(
                source(Vec::new()),
                &hint(faulty_decoder::EXTENSION),
                OUTPUT,
                &[
                    ParamValue::Choice(mode.choice()),
                    ParamValue::Integer(0),
                    ParamValue::Integer(good_frames),
                ],
            )
            .unwrap();
        decoder
    }

    // nornheim: SOFT-9
    #[test]
    fn probe_of_a_file_in_the_decoders_format_answers_certain() {
        let runtime = runtime();
        let mut decoder = instance(&runtime, Fixture::PcmDecoder);

        assert_eq!(
            decoder.probe(source(pcm_file()), &hint("sxpcm")),
            Ok(ProbeMatch::Certain)
        );
    }

    // nornheim: SOFT-9
    #[test]
    fn probe_of_a_file_in_another_format_answers_no() {
        let runtime = runtime();
        let mut decoder = instance(&runtime, Fixture::PcmDecoder);

        assert_eq!(
            decoder.probe(source(b"RIFF....WAVEfmt ".to_vec()), &hint("wav")),
            Ok(ProbeMatch::No)
        );
    }

    // nornheim: SOFT-9/AC11
    #[test]
    fn open_reports_the_format_and_length_of_the_file() {
        let runtime = runtime();
        let mut decoder = instance(&runtime, Fixture::PcmDecoder);

        let info = decoder
            .open(source(pcm_file()), &hint("sxpcm"), OUTPUT, &[])
            .unwrap();

        assert_eq!(
            info,
            SourceInfo {
                sample_rate: 44_100,
                channels: 2,
                frames: Some(4),
                seekable: true,
                subsongs: 1,
                format_name: "SXPCM".into(),
                bits_per_sample: Some(16),
                bit_rate: Some(44_100 * 2 * 16),
                lossless: true,
            }
        );
    }

    // nornheim: SOFT-9/AC11, SOFT-9/AC14
    #[test]
    fn decode_returns_the_samples_of_the_file_channel_after_channel() {
        let runtime = runtime();
        let mut decoder = open_pcm(&runtime);

        assert_eq!(decoder.decode(1024), Ok(planar(&SAMPLES)));
    }

    // nornheim: SOFT-9/AC11
    #[test]
    fn decode_of_fewer_frames_than_remain_returns_that_many_frames() {
        let runtime = runtime();
        let mut decoder = open_pcm(&runtime);

        assert_eq!(decoder.decode(3), Ok(planar(&SAMPLES[..6])));
    }

    // nornheim: SOFT-9/AC11
    #[test]
    fn decode_after_the_last_frame_returns_an_empty_block() {
        let runtime = runtime();
        let mut decoder = open_pcm(&runtime);
        decoder.decode(1024).unwrap();

        assert_eq!(decoder.decode(1024), Ok(Vec::new()));
    }

    // nornheim: SOFT-9/AC11
    #[test]
    fn decode_after_a_seek_returns_the_samples_from_that_frame() {
        let runtime = runtime();
        let mut decoder = open_pcm(&runtime);
        decoder.decode(1024).unwrap();
        decoder.seek(2).unwrap();

        assert_eq!(decoder.decode(1024), Ok(planar(&SAMPLES[4..])));
    }

    // nornheim: SOFT-9/AC11
    #[test]
    fn seek_reports_the_frame_it_reached() {
        let runtime = runtime();
        let mut decoder = open_pcm(&runtime);

        assert_eq!(decoder.seek(3), Ok(3));
    }

    // nornheim: SOFT-9/AC11
    #[test]
    fn metadata_returns_the_tags_of_the_file() {
        let runtime = runtime();
        let mut decoder = open_pcm(&runtime);

        assert_eq!(
            decoder.metadata(),
            Ok(vec![
                Tag {
                    key: "title".into(),
                    value: "Blue".into()
                },
                Tag {
                    key: "artist".into(),
                    value: "Ada".into()
                },
            ])
        );
    }

    // nornheim: SOFT-9/AC11
    #[test]
    fn pictures_returns_the_picture_of_the_file() {
        let runtime = runtime();
        let mut decoder = open_pcm(&runtime);

        assert_eq!(
            decoder.pictures(),
            Ok(vec![Picture {
                kind: PictureKind::FrontCover,
                media_type: "image/png".into(),
                data: vec![1, 2, 3],
            }])
        );
    }

    // nornheim: SOFT-9/AC13
    #[test]
    fn tag_value_over_its_limit_is_cut_to_the_limit() {
        let runtime = runtime();
        let limits = DecoderLimits {
            tag_value_chars: 2,
            ..DecoderLimits::default()
        };
        let mut decoder = instance_with(&runtime, Fixture::PcmDecoder, limits);
        decoder
            .open(source(pcm_file()), &hint("sxpcm"), OUTPUT, &[])
            .unwrap();

        let values: Vec<String> = decoder
            .metadata()
            .unwrap()
            .into_iter()
            .map(|tag| tag.value)
            .collect();

        assert_eq!(values, ["Bl", "Ad"]);
    }

    // nornheim: SOFT-9/AC13
    #[test]
    fn tags_beyond_the_limit_on_their_number_are_left_out() {
        let runtime = runtime();
        let limits = DecoderLimits {
            tags: 1,
            ..DecoderLimits::default()
        };
        let mut decoder = instance_with(&runtime, Fixture::PcmDecoder, limits);
        decoder
            .open(source(pcm_file()), &hint("sxpcm"), OUTPUT, &[])
            .unwrap();

        assert_eq!(decoder.metadata().unwrap().len(), 1);
    }

    // nornheim: SOFT-9/AC13
    #[test]
    fn picture_over_its_size_limit_is_dropped_and_counted() {
        let runtime = runtime();
        let limits = DecoderLimits {
            picture_bytes: 2,
            ..DecoderLimits::default()
        };
        let mut decoder = instance_with(&runtime, Fixture::PcmDecoder, limits);
        decoder
            .open(source(pcm_file()), &hint("sxpcm"), OUTPUT, &[])
            .unwrap();

        let pictures = decoder.pictures().unwrap();

        assert_eq!((pictures.len(), decoder.dropped_pictures()), (0, 1));
    }

    // nornheim: SOFT-9
    #[test]
    fn file_shorter_than_its_header_states_fails_decode_with_bad_data() {
        let runtime = runtime();
        let mut file = pcm_file();
        file.truncate(file.len() - 4);
        let mut decoder = instance(&runtime, Fixture::PcmDecoder);
        decoder
            .open(source(file), &hint("sxpcm"), OUTPUT, &[])
            .unwrap();

        assert_eq!(
            decoder.decode(1024),
            Err(DecodeError::Plugin(PluginError::BadData(
                "the file ends before the length its header states".into()
            )))
        );
    }

    // nornheim: SOFT-9
    #[test]
    fn open_of_a_file_in_another_format_fails_as_unsupported() {
        let runtime = runtime();
        let mut decoder = instance(&runtime, Fixture::PcmDecoder);

        assert_eq!(
            decoder.open(
                source(b"not sxpcm at all".to_vec()),
                &hint("sxpcm"),
                OUTPUT,
                &[]
            ),
            Err(DecodeError::Plugin(PluginError::Unsupported(
                "not an SXPCM file".into()
            )))
        );
    }

    // nornheim: SOFT-9
    #[test]
    fn decode_before_open_fails_as_not_open() {
        let runtime = runtime();
        let mut decoder = instance(&runtime, Fixture::PcmDecoder);

        assert_eq!(decoder.decode(1024), Err(DecodeError::NotOpen));
    }

    fn tone_file() -> Vec<u8> {
        sxtone::write_file(&[
            sxtone::Subsong {
                period_at_48k: 100,
                amplitude: 0.5,
            },
            sxtone::Subsong {
                period_at_48k: 30,
                amplitude: 0.25,
            },
        ])
    }

    // nornheim: SOFT-9/AC11
    #[test]
    fn synthesizing_decoder_reports_the_output_format_it_was_given_and_no_length() {
        let runtime = runtime();
        let mut decoder = instance(&runtime, Fixture::ToneDecoder);

        let info = decoder
            .open(source(tone_file()), &hint("sxtone"), OUTPUT, &[])
            .unwrap();

        assert_eq!(
            (
                info.sample_rate,
                info.channels,
                info.frames,
                info.seekable,
                info.subsongs
            ),
            (48_000, 2, None, false, 2)
        );
    }

    // nornheim: SOFT-9/AC14
    #[test]
    fn synthesizing_decoder_renders_at_the_output_rate_it_was_given() {
        let runtime = runtime();
        let mut decoder = instance(&runtime, Fixture::ToneDecoder);
        let config = OpenConfig {
            output_sample_rate: 96_000,
            ..OUTPUT
        };
        decoder
            .open(source(tone_file()), &hint("sxtone"), config, &[])
            .unwrap();

        let block = decoder.decode(500).unwrap();

        let first = sxtone::parse(&tone_file()).unwrap()[0];
        assert_eq!(block, sxtone::render(first, 96_000, 2, 0, 500));
    }

    // nornheim: SOFT-9/AC14
    #[test]
    fn second_block_of_a_synthesizing_decoder_continues_the_first() {
        let runtime = runtime();
        let mut decoder = instance(&runtime, Fixture::ToneDecoder);
        decoder
            .open(source(tone_file()), &hint("sxtone"), OUTPUT, &[])
            .unwrap();
        decoder.decode(300).unwrap();

        let block = decoder.decode(300).unwrap();

        let first = sxtone::parse(&tone_file()).unwrap()[0];
        assert_eq!(block, sxtone::render(first, 48_000, 2, 300, 300));
    }

    // nornheim: SOFT-9/AC14
    #[test]
    fn subsong_given_at_open_is_the_one_rendered() {
        let runtime = runtime();
        let mut decoder = instance(&runtime, Fixture::ToneDecoder);
        let config = OpenConfig {
            subsong: 1,
            ..OUTPUT
        };
        decoder
            .open(source(tone_file()), &hint("sxtone"), config, &[])
            .unwrap();

        let block = decoder.decode(100).unwrap();

        let second = sxtone::parse(&tone_file()).unwrap()[1];
        assert_eq!(block, sxtone::render(second, 48_000, 2, 0, 100));
    }

    // nornheim: SOFT-9/AC11
    #[test]
    fn seek_on_a_source_that_cannot_seek_fails_as_unsupported() {
        let runtime = runtime();
        let mut decoder = instance(&runtime, Fixture::ToneDecoder);
        decoder
            .open(source(tone_file()), &hint("sxtone"), OUTPUT, &[])
            .unwrap();

        assert_eq!(
            decoder.seek(10),
            Err(DecodeError::Plugin(PluginError::Unsupported(
                "this source cannot seek".into()
            )))
        );
    }

    // nornheim: SOFT-9
    #[test]
    fn open_that_the_plugin_refuses_returns_the_plugins_error() {
        let runtime = runtime();
        let mut decoder = instance(&runtime, Fixture::FaultyDecoder);

        let result = decoder.open(
            source(Vec::new()),
            &hint(faulty_decoder::EXTENSION),
            OUTPUT,
            &[ParamValue::Choice(faulty_decoder::Mode::OpenFails.choice())],
        );

        assert_eq!(
            result,
            Err(DecodeError::Plugin(PluginError::BadData(
                "fixture: open fails".into()
            )))
        );
    }

    #[test]
    fn frames_before_a_mid_track_fault_decode_correctly() {
        let runtime = runtime();
        let mut decoder = faulty(&runtime, faulty_decoder::Mode::ErrorMidTrack, 100);

        assert_eq!(decoder.decode(1024), Ok(vec![faulty_decoder::SAMPLE; 200]));
    }

    // nornheim: SOFT-9
    #[test]
    fn error_mid_track_is_returned_as_the_plugins_error() {
        let runtime = runtime();
        let mut decoder = faulty(&runtime, faulty_decoder::Mode::ErrorMidTrack, 100);
        decoder.decode(1024).unwrap();

        assert_eq!(
            decoder.decode(1024),
            Err(DecodeError::Plugin(PluginError::BadData(
                "fixture: error mid-track".into()
            )))
        );
    }

    // nornheim: SOFT-8/AC9
    #[test]
    fn trap_mid_track_fails_the_instance() {
        let runtime = runtime();
        let mut decoder = faulty(&runtime, faulty_decoder::Mode::TrapMidTrack, 0);

        assert!(matches!(
            decoder.decode(1024),
            Err(DecodeError::Failed(Failure::Trap(_)))
        ));
    }

    // nornheim: SOFT-9/AC12
    #[test]
    fn block_that_is_not_whole_frames_is_rejected_as_malformed() {
        let runtime = runtime();
        let mut decoder = faulty(&runtime, faulty_decoder::Mode::MalformedBlock, 0);

        assert_eq!(
            decoder.decode(10),
            Err(DecodeError::MalformedBlock {
                samples: 21,
                channels: 2,
                max_frames: 10,
            })
        );
    }

    // nornheim: SOFT-9/AC12
    #[test]
    fn block_with_more_frames_than_asked_for_is_rejected_as_malformed() {
        let runtime = runtime();
        let mut decoder = faulty(&runtime, faulty_decoder::Mode::TooManyFrames, 0);

        assert_eq!(
            decoder.decode(10),
            Err(DecodeError::MalformedBlock {
                samples: 22,
                channels: 2,
                max_frames: 10,
            })
        );
    }

    // nornheim: SOFT-9/AC13
    #[test]
    fn samples_that_are_not_finite_are_replaced_with_silence() {
        let runtime = runtime();
        let mut decoder = faulty(&runtime, faulty_decoder::Mode::NonFinite, 0);

        assert_eq!(decoder.decode(10), Ok(vec![0.0; 20]));
    }

    // nornheim: SOFT-9/AC13
    #[test]
    fn samples_replaced_with_silence_are_counted() {
        let runtime = runtime();
        let mut decoder = faulty(&runtime, faulty_decoder::Mode::NonFinite, 0);
        decoder.decode(10).unwrap();

        assert_eq!(decoder.sanitized_samples(), 20);
    }

    // nornheim: SOFT-11
    #[test]
    fn diagnostics_count_one_call_per_decode() {
        let runtime = runtime();
        let mut decoder = open_pcm(&runtime);
        decoder.decode(2).unwrap();
        decoder.decode(2).unwrap();

        assert_eq!(decoder.sandbox().diagnostics().snapshot().calls, 2);
    }

    // nornheim: SOFT-8/AC8
    #[test]
    fn decode_call_that_does_not_return_fails_with_its_time_limit() {
        let runtime = runtime();
        let component =
            Component::new(runtime.engine(), Fixture::FaultyDecoder.component()).unwrap();
        let times = DecoderTimeLimits {
            decode: Duration::from_millis(30),
            ..DecoderTimeLimits::default()
        };
        let mut decoder = DecoderInstance::new(
            &runtime,
            &component,
            InstanceConfig {
                kind: PluginKind::Decoder,
                plugin: None,
                memory_ceiling: 64 * 1024 * 1024,
                assets: Assets::none(),
            },
            DecoderLimits::default(),
            times,
        )
        .unwrap();
        decoder
            .open(
                source(Vec::new()),
                &hint(faulty_decoder::EXTENSION),
                OUTPUT,
                &[ParamValue::Choice(faulty_decoder::Mode::Hang.choice())],
            )
            .unwrap();

        assert_eq!(
            decoder.decode(10),
            Err(DecodeError::Failed(Failure::TimeLimit {
                limit: Duration::from_millis(30)
            }))
        );
    }
}
