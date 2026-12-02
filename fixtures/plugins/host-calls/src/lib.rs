//! Fixture DSP plugin that calls the functions a plugin may import from the
//! host. What it does and reports is defined in
//! `softaux_fixture_model::host_calls`.

use std::cell::Cell;

use bindings::exports::softaux::plugin::dsp::{Guest, Processed, StreamConfig, StreamInfo};
use bindings::softaux::plugin::host::{LogLevel, asset, log};
use bindings::softaux::plugin::types::{ParamChange, ParamValue, PluginError};
use softaux_fixture_model::host_calls::{
    ASSET_NAME, LINE_CHARACTER, PARAM_LINE_LENGTH, PARAM_LINES, SAMPLE_ASSET_AT_PREPARE,
    SAMPLE_ASSET_IN_PROCESS,
};

thread_local! {
    static ASSET_AT_PREPARE: Cell<f32> = const { Cell::new(-1.0) };
    static LINES: Cell<u32> = const { Cell::new(0) };
    static LINE_LENGTH: Cell<u32> = const { Cell::new(0) };
    static CHANNELS: Cell<usize> = const { Cell::new(1) };
}

fn apply(param: u32, value: &ParamValue) {
    match (param, value) {
        (PARAM_LINES, ParamValue::Integer(lines)) => LINES.set((*lines).max(0) as u32),
        (PARAM_LINE_LENGTH, ParamValue::Integer(length)) => {
            LINE_LENGTH.set((*length).max(0) as u32);
        }
        _ => {}
    }
}

struct Plugin;

impl Guest for Plugin {
    fn prepare(config: StreamConfig, params: Vec<ParamValue>) -> Result<StreamInfo, PluginError> {
        for (index, value) in params.iter().enumerate() {
            apply(index as u32, value);
        }
        CHANNELS.set(config.channels.max(1) as usize);
        match asset(ASSET_NAME) {
            Some(contents) => {
                ASSET_AT_PREPARE.set(contents.first().map_or(-1.0, |byte| f32::from(*byte)));
                log(LogLevel::Info, "asset read at prepare");
            }
            None => log(LogLevel::Info, "no asset at prepare"),
        }
        Ok(StreamInfo {
            latency_frames: 0,
            tail_frames: 0,
        })
    }

    fn process(mut samples: Vec<f32>, changes: Vec<ParamChange>) -> Processed {
        for change in &changes {
            apply(change.param, &change.value);
        }
        let line: String =
            std::iter::repeat_n(LINE_CHARACTER, LINE_LENGTH.get() as usize).collect();
        for _ in 0..LINES.get() {
            log(LogLevel::Warning, &line);
        }
        let asset_in_process = if asset(ASSET_NAME).is_some() {
            1.0
        } else {
            0.0
        };
        if let Some(sample) = samples.get_mut(SAMPLE_ASSET_AT_PREPARE) {
            *sample = ASSET_AT_PREPARE.get();
        }
        if let Some(sample) = samples.get_mut(SAMPLE_ASSET_IN_PROCESS) {
            *sample = asset_in_process;
        }
        Processed {
            frames_read: (samples.len() / CHANNELS.get()) as u32,
            samples,
        }
    }

    fn reset() {}

    fn save_state() -> Vec<u8> {
        Vec::new()
    }

    fn load_state(_state: Vec<u8>) -> Result<(), PluginError> {
        Ok(())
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
        world: "dsp-plugin",
    });

    use super::Plugin;

    export!(Plugin);
}
