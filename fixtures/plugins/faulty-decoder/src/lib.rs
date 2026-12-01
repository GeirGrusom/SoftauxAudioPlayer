//! Fixture decoder that misbehaves on request.
//!
//! Its parameters, modes and output are defined in
//! `softaux_fixture_model::faulty_decoder`.

use std::cell::Cell;
use std::hint::black_box;

use bindings::exports::softaux::plugin::decoder::{
    Guest, OpenConfig, Picture, ProbeMatch, SourceHint, SourceInfo, Tag,
};
use bindings::softaux::plugin::io::InputStream;
use bindings::softaux::plugin::types::{ParamValue, PluginError};
use softaux_fixture_model::faulty_decoder::{
    EXTENSION, Mode, PARAM_GOOD_FRAMES, PARAM_MODE, PARAM_WORK, SAMPLE,
};

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Good) };
    static WORK: Cell<u32> = const { Cell::new(0) };
    static GOOD_FRAMES: Cell<u64> = const { Cell::new(0) };
    static CHANNELS: Cell<u32> = const { Cell::new(0) };
    static TOTAL_FRAMES: Cell<u64> = const { Cell::new(0) };
    static POSITION: Cell<u64> = const { Cell::new(0) };
}

fn apply(param: u32, value: &ParamValue) {
    match (param, value) {
        (PARAM_MODE, ParamValue::Choice(choice)) => MODE.set(Mode::from_choice(*choice)),
        (PARAM_WORK, ParamValue::Integer(work)) => WORK.set((*work).max(0) as u32),
        (PARAM_GOOD_FRAMES, ParamValue::Integer(frames)) => {
            GOOD_FRAMES.set((*frames).max(0) as u64)
        }
        _ => {}
    }
}

struct Plugin;

impl Guest for Plugin {
    fn probe(_input: &InputStream, hint: SourceHint) -> ProbeMatch {
        if hint.extension.as_deref() == Some(EXTENSION) {
            ProbeMatch::Certain
        } else {
            ProbeMatch::No
        }
    }

    fn open(
        _input: InputStream,
        _hint: SourceHint,
        config: OpenConfig,
        params: Vec<ParamValue>,
    ) -> Result<SourceInfo, PluginError> {
        for (index, value) in params.iter().enumerate() {
            apply(index as u32, value);
        }
        if MODE.get() == Mode::OpenFails {
            return Err(PluginError::BadData("fixture: open fails".into()));
        }
        CHANNELS.set(config.output_channels);
        TOTAL_FRAMES.set(u64::from(config.output_sample_rate));
        POSITION.set(0);
        Ok(SourceInfo {
            sample_rate: config.output_sample_rate,
            channels: config.output_channels,
            frames: Some(u64::from(config.output_sample_rate)),
            seekable: false,
            subsongs: 1,
            format_name: "SXFAULT".into(),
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
        let position = POSITION.get();
        let channels = CHANNELS.get() as usize;
        let mode = MODE.get();
        let faulting = position >= GOOD_FRAMES.get();

        // Before the fault point every mode decodes correctly, in blocks that
        // stop at the fault point.
        let limit = if faulting {
            TOTAL_FRAMES.get()
        } else {
            GOOD_FRAMES.get().min(TOTAL_FRAMES.get())
        };
        let frames = u64::from(max_frames).min(limit - position) as usize;

        if faulting {
            match mode {
                Mode::ErrorMidTrack => {
                    return Err(PluginError::BadData("fixture: error mid-track".into()));
                }
                Mode::TrapMidTrack => std::process::abort(),
                Mode::Hang => loop {
                    std::hint::spin_loop();
                },
                Mode::MalformedBlock => return Ok(vec![SAMPLE; frames * channels + 1]),
                Mode::TooManyFrames => {
                    return Ok(vec![SAMPLE; (max_frames as usize + 1) * channels]);
                }
                Mode::Slow => {
                    let mut accumulator = 0u32;
                    for _ in 0..frames as u64 * u64::from(WORK.get()) {
                        accumulator = black_box(accumulator.wrapping_mul(31).wrapping_add(7));
                    }
                    black_box(accumulator);
                }
                Mode::NonFinite => {
                    POSITION.set(position + frames as u64);
                    return Ok(vec![f32::NAN; frames * channels]);
                }
                Mode::Good | Mode::OpenFails => {}
            }
        }

        POSITION.set(position + frames as u64);
        Ok(vec![SAMPLE; frames * channels])
    }

    fn seek(_frame: u64) -> Result<u64, PluginError> {
        Err(PluginError::Unsupported("this source cannot seek".into()))
    }

    fn set_param(param: u32, value: ParamValue) {
        apply(param, &value);
    }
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
