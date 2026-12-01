//! One stretcher plugin instance: a sandbox around one stream of audio whose
//! tempo and pitch are being changed.
//!
//! A stretcher gives back another number of frames than it is given and
//! holds audio back as its method needs, so the host cannot check a block
//! against the block that went in. What it checks instead is what the caller
//! leans on: that a block is whole frames, that the plugin has not made far
//! more audio than its input and the tempo allow, that every sample is
//! finite, and that the place in the input the plugin gives for a block
//! moves forward and stays inside the input. Everything is checked before it
//! leaves this module.

use std::time::{Duration, Instant};

use wasmtime::component::Component;

use crate::bindings::stretcher_plugin::StretcherPlugin;
pub use crate::bindings::stretcher_plugin::exports::softaux::plugin::stretcher::{
    Rate, StretchConfig, Stretched,
};
pub use crate::bindings::types::{ParamValue, PluginError};
use crate::host_state::Phase;
use crate::sandbox::{Failure, InstanceConfig, PluginRuntime, Sandbox};

/// The lowest tempo and pitch a stretcher is asked for.
pub const MIN_RATE: f32 = 0.25;
/// The highest tempo and pitch a stretcher is asked for.
pub const MAX_RATE: f32 = 4.0;

/// How long each stretcher call may take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StretcherTimeLimits {
    pub prepare: Duration,
    /// `process` and `drain`.
    pub process: Duration,
    /// `reset` and `set-param`.
    pub control: Duration,
}

impl Default for StretcherTimeLimits {
    fn default() -> Self {
        Self {
            prepare: Duration::from_secs(5),
            process: Duration::from_secs(2),
            control: Duration::from_secs(2),
        }
    }
}

/// Why an instance could not be prepared.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PrepareError {
    /// The plugin cannot work with the format or the parameters it was given.
    #[error("the stretcher could not prepare: {0:?}")]
    Plugin(PluginError),
    /// The format is not one audio can have.
    #[error("a stretcher cannot be prepared for {channels} channels at {sample_rate} Hz")]
    InvalidFormat { sample_rate: u32, channels: u32 },
    #[error(transparent)]
    Failed(#[from] Failure),
}

/// What is wrong with a block a stretcher returned.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Malformed {
    #[error("{samples} samples, which is not whole frames of {channels} channels")]
    PartFrame { samples: usize, channels: u32 },
    #[error(
        "{frames} frames, which brings what it has returned to more than the {allowed} frames its input and the tempo allow"
    )]
    TooManyFrames { frames: u64, allowed: u64 },
    #[error("a position of {position}, which is before the {previous} of the block before it")]
    PositionBackwards { position: f64, previous: f64 },
    #[error("a position of {position}, when it has been given {given} frames of input")]
    PositionBeyondInput { position: f64, given: u64 },
}

/// Why a stretcher call did not give a usable result.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum StretchError {
    /// The plugin reported an error. The instance is still usable.
    #[error("the stretcher reported: {0:?}")]
    Plugin(PluginError),
    /// The plugin returned a block that breaks the contract.
    #[error("the stretcher returned a malformed block: {0}")]
    MalformedBlock(#[from] Malformed),
    /// The caller asked for a rate no stretcher is asked for.
    #[error(
        "a tempo of {tempo} and a pitch of {pitch} were asked for; both are from {MIN_RATE} to {MAX_RATE}"
    )]
    InvalidRate { tempo: f32, pitch: f32 },
    /// The caller gave a block that is not what the stretcher was prepared
    /// for.
    #[error(
        "the block given holds {samples} samples; it is to be whole frames of {channels} channels, {max_block_frames} at most"
    )]
    InvalidInput {
        samples: usize,
        channels: u32,
        max_block_frames: u32,
    },
    /// The instance failed and is no longer usable.
    #[error(transparent)]
    Failed(#[from] Failure),
}

/// A stretcher plugin instance, prepared for one format.
pub struct StretcherInstance {
    sandbox: Sandbox,
    plugin: StretcherPlugin,
    config: StretchConfig,
    times: StretcherTimeLimits,
    /// Frames of input given since `prepare` or the last `reset`.
    given: u64,
    /// Frames the input given and the tempos it was given at allow.
    allowed: f64,
    /// Frames returned since `prepare` or the last `reset`.
    returned: u64,
    /// The position of the last block that held frames.
    last_position: Option<f64>,
    sanitized_samples: u64,
}

impl StretcherInstance {
    /// Creates an instance of the stretcher `component` and prepares it for
    /// `stream`. `params` holds the value of every parameter of the plugin,
    /// in manifest order.
    pub fn prepare(
        runtime: &PluginRuntime,
        component: &Component,
        config: InstanceConfig,
        stream: StretchConfig,
        params: &[ParamValue],
        times: StretcherTimeLimits,
    ) -> Result<Self, PrepareError> {
        if stream.channels == 0 || stream.sample_rate == 0 || stream.max_block_frames == 0 {
            return Err(PrepareError::InvalidFormat {
                sample_rate: stream.sample_rate,
                channels: stream.channels,
            });
        }
        let mut sandbox = runtime.instantiate(component, config)?;
        let instance = *sandbox.instance();
        let plugin = StretcherPlugin::new(sandbox.store_mut(), &instance)
            .map_err(|error| Failure::Instantiation(format!("{error:#}")))?;
        sandbox
            .call(Phase::Setup, times.prepare, |store, _| {
                plugin
                    .softaux_plugin_stretcher()
                    .call_prepare(store, stream, params)
            })?
            .map_err(PrepareError::Plugin)?;
        Ok(Self {
            sandbox,
            plugin,
            config: stream,
            times,
            given: 0,
            allowed: 0.0,
            returned: 0,
            last_position: None,
            sanitized_samples: 0,
        })
    }

    /// The format the instance was prepared for.
    pub fn config(&self) -> StretchConfig {
        self.config
    }

    /// Gives the stretcher a block, channel after channel, and returns the
    /// output that is ready: whole frames, every sample finite, with the
    /// place in the input its first frame is from.
    pub fn process(&mut self, samples: &[f32], rate: Rate) -> Result<Stretched, StretchError> {
        check_rate(rate)?;
        let channels = self.config.channels as usize;
        let frames = samples.len() / channels;
        if !samples.len().is_multiple_of(channels) || frames > self.config.max_block_frames as usize
        {
            return Err(StretchError::InvalidInput {
                samples: samples.len(),
                channels: self.config.channels,
                max_block_frames: self.config.max_block_frames,
            });
        }

        let plugin = &self.plugin;
        let start = Instant::now();
        let result = self
            .sandbox
            .call(Phase::Running, self.times.process, |store, _| {
                plugin
                    .softaux_plugin_stretcher()
                    .call_process(store, samples, rate)
            });
        self.sandbox.diagnostics().record_call(start.elapsed());
        let block = result?.map_err(StretchError::Plugin)?;

        self.given += frames as u64;
        self.allowed += frames as f64 / f64::from(rate.tempo);
        self.checked(block)
    }

    /// Asks for output the stretcher still holds, when no more input is
    /// coming. A block of no frames means there is none left.
    pub fn drain(&mut self, rate: Rate) -> Result<Stretched, StretchError> {
        check_rate(rate)?;
        let plugin = &self.plugin;
        let start = Instant::now();
        let result = self
            .sandbox
            .call(Phase::Running, self.times.process, |store, _| {
                plugin.softaux_plugin_stretcher().call_drain(store, rate)
            });
        self.sandbox.diagnostics().record_call(start.elapsed());
        let block = result?.map_err(StretchError::Plugin)?;
        self.checked(block)
    }

    /// Has the stretcher forget everything it has taken in, as after a seek.
    /// The next input is counted from 0.
    pub fn reset(&mut self) -> Result<(), StretchError> {
        let plugin = &self.plugin;
        self.sandbox
            .call(Phase::Running, self.times.control, |store, _| {
                plugin.softaux_plugin_stretcher().call_reset(store)
            })?;
        self.given = 0;
        self.allowed = 0.0;
        self.returned = 0;
        self.last_position = None;
        Ok(())
    }

    /// Passes a changed value of one of the plugin's own parameters to it.
    pub fn set_param(&mut self, param: u32, value: ParamValue) -> Result<(), StretchError> {
        let plugin = &self.plugin;
        Ok(self
            .sandbox
            .call(Phase::Running, self.times.control, |store, _| {
                plugin
                    .softaux_plugin_stretcher()
                    .call_set_param(store, param, value)
            })?)
    }

    /// Checks a block the plugin returned against the contract, and replaces
    /// samples that are not finite with silence.
    fn checked(&mut self, mut block: Stretched) -> Result<Stretched, StretchError> {
        let channels = self.config.channels as usize;
        if !block.samples.len().is_multiple_of(channels) {
            return Err(Malformed::PartFrame {
                samples: block.samples.len(),
                channels: self.config.channels,
            }
            .into());
        }
        let frames = (block.samples.len() / channels) as u64;

        // How a stretcher rounds, and how much it holds back and lets go of
        // at once, is its own affair: a block's worth of slack covers it.
        let allowed = self.allowed.ceil() as u64 + u64::from(self.config.max_block_frames);
        if self.returned + frames > allowed {
            return Err(Malformed::TooManyFrames { frames, allowed }.into());
        }

        // A block of no frames is from nowhere in the input.
        if frames > 0 {
            let position = block.position;
            if let Some(previous) = self.last_position
                && position < previous
            {
                return Err(Malformed::PositionBackwards { position, previous }.into());
            }
            // Written so that a position that is not a number fails it.
            if !(0.0..=self.given as f64).contains(&position) {
                return Err(Malformed::PositionBeyondInput {
                    position,
                    given: self.given,
                }
                .into());
            }
            self.last_position = Some(position);
        }
        self.returned += frames;

        let mut sanitized = 0;
        for sample in block
            .samples
            .iter_mut()
            .filter(|sample| !sample.is_finite())
        {
            *sample = 0.0;
            sanitized += 1;
        }
        self.sanitized_samples += sanitized;
        self.sandbox
            .diagnostics()
            .count_sanitized_samples(sanitized);
        Ok(block)
    }

    /// Samples that were not finite and were replaced with silence.
    pub fn sanitized_samples(&self) -> u64 {
        self.sanitized_samples
    }

    /// The sandbox, for diagnostics.
    pub fn sandbox(&self) -> &Sandbox {
        &self.sandbox
    }
}

fn check_rate(rate: Rate) -> Result<(), StretchError> {
    let usable = |value: f32| (MIN_RATE..=MAX_RATE).contains(&value);
    if usable(rate.tempo) && usable(rate.pitch) {
        Ok(())
    } else {
        Err(StretchError::InvalidRate {
            tempo: rate.tempo,
            pitch: rate.pitch,
        })
    }
}

#[cfg(test)]
mod tests {
    use softaux_test_fixtures::Fixture;
    use softaux_test_fixtures::model::faulty_stretcher::{
        BEYOND_BY, ERROR_TEXT, Mode, PARAM_MODE, TOO_MANY_TIMES,
    };
    use softaux_test_fixtures::model::stretcher as model;

    use super::*;
    use crate::engine;
    use crate::host_state::Assets;
    use crate::manifest::{Manifest, PluginKind};
    use crate::sandbox::MemoryPolicy;

    const STEREO: StretchConfig = StretchConfig {
        sample_rate: 48_000,
        channels: 2,
        max_block_frames: 512,
    };

    const UNCHANGED: Rate = Rate {
        tempo: 1.0,
        pitch: 1.0,
    };

    fn at_tempo(tempo: f32) -> Rate {
        Rate { tempo, pitch: 1.0 }
    }

    fn runtime() -> PluginRuntime {
        PluginRuntime::new(engine::new().unwrap()).unwrap()
    }

    fn config(fixture: Fixture, memory_ceiling: usize) -> InstanceConfig {
        InstanceConfig {
            kind: PluginKind::Stretcher,
            plugin: Some(fixture.id().to_owned()),
            memory_ceiling,
            assets: Assets::none(),
        }
    }

    fn prepared(
        runtime: &PluginRuntime,
        fixture: Fixture,
        params: &[ParamValue],
        times: StretcherTimeLimits,
    ) -> StretcherInstance {
        let component = Component::new(runtime.engine(), fixture.component()).unwrap();
        StretcherInstance::prepare(
            runtime,
            &component,
            config(fixture, 16 * 1024 * 1024),
            STEREO,
            params,
            times,
        )
        .unwrap()
    }

    /// The fixture that stretches, holding back `hold` frames.
    fn stretcher(runtime: &PluginRuntime, hold: i32) -> StretcherInstance {
        prepared(
            runtime,
            Fixture::Stretcher,
            &[ParamValue::Integer(hold)],
            StretcherTimeLimits::default(),
        )
    }

    /// The fixture that misbehaves, in `mode`.
    fn faulty(runtime: &PluginRuntime, mode: Mode) -> StretcherInstance {
        faulty_within(runtime, mode, StretcherTimeLimits::default())
    }

    fn faulty_within(
        runtime: &PluginRuntime,
        mode: Mode,
        times: StretcherTimeLimits,
    ) -> StretcherInstance {
        prepared(
            runtime,
            Fixture::FaultyStretcher,
            &[ParamValue::Choice(mode.choice()), ParamValue::Integer(0)],
            times,
        )
    }

    /// `frames` frames of stereo, channel after channel: the left counts up
    /// from `from`, the right is its negative.
    fn block(from: usize, frames: usize) -> Vec<f32> {
        let left = (from..from + frames).map(|frame| frame as f32);
        let right = (from..from + frames).map(|frame| -(frame as f32));
        left.chain(right).collect()
    }

    fn of_model(stretched: model::Stretched) -> Stretched {
        Stretched {
            samples: stretched.samples,
            position: stretched.position,
        }
    }

    // nornheim: SOFT-63/AC1
    #[test]
    fn instance_is_prepared_for_the_format_it_was_given() {
        let runtime = runtime();

        let instance = stretcher(&runtime, 0);

        assert_eq!(instance.config(), STEREO);
    }

    // nornheim: SOFT-63/AC1
    #[test]
    fn memory_ceiling_of_a_stretcher_is_what_its_manifest_asks_for() {
        let manifest = Manifest::parse(Fixture::Stretcher.manifest()).unwrap();

        assert_eq!(MemoryPolicy::default().ceiling(&manifest), 16 * 1024 * 1024);
    }

    // nornheim: SOFT-63/AC1
    #[test]
    fn stretcher_that_needs_more_memory_than_its_ceiling_fails_naming_the_ceiling() {
        let runtime = runtime();
        let component = Component::new(runtime.engine(), Fixture::Stretcher.component()).unwrap();
        // One page is less than the component starts with.
        let ceiling = 64 * 1024;

        let result = StretcherInstance::prepare(
            &runtime,
            &component,
            config(Fixture::Stretcher, ceiling),
            STEREO,
            &[ParamValue::Integer(0)],
            StretcherTimeLimits::default(),
        );

        assert!(matches!(
            result.err(),
            Some(PrepareError::Failed(Failure::MemoryLimit { ceiling: named, .. })) if named == ceiling
        ));
    }

    // nornheim: SOFT-63/AC1
    #[test]
    fn format_with_no_channels_is_refused_naming_the_format() {
        let runtime = runtime();
        let component = Component::new(runtime.engine(), Fixture::Stretcher.component()).unwrap();

        let result = StretcherInstance::prepare(
            &runtime,
            &component,
            config(Fixture::Stretcher, 16 * 1024 * 1024),
            StretchConfig {
                channels: 0,
                ..STEREO
            },
            &[],
            StretcherTimeLimits::default(),
        );

        assert_eq!(
            result.err(),
            Some(PrepareError::InvalidFormat {
                sample_rate: 48_000,
                channels: 0
            })
        );
    }

    // nornheim: SOFT-63/AC3
    #[test]
    fn block_at_half_tempo_comes_back_as_the_model_works_it_out() {
        let runtime = runtime();
        let mut instance = stretcher(&runtime, 0);
        let input = block(0, 100);

        let stretched = instance.process(&input, at_tempo(0.5)).unwrap();

        assert_eq!(
            stretched,
            of_model(model::Stretcher::new(2).process(&input, 0.5))
        );
    }

    // nornheim: SOFT-63/AC3
    #[test]
    fn block_at_double_tempo_holds_half_as_many_frames() {
        let runtime = runtime();
        let mut instance = stretcher(&runtime, 0);

        let stretched = instance.process(&block(0, 100), at_tempo(2.0)).unwrap();

        assert_eq!(stretched.samples.len(), 50 * 2);
    }

    // nornheim: SOFT-63/AC2
    #[test]
    fn position_of_a_later_block_is_the_place_in_the_input_its_first_frame_is_from() {
        let runtime = runtime();
        let mut instance = stretcher(&runtime, 0);
        instance.process(&block(0, 100), at_tempo(2.0)).unwrap();

        let stretched = instance.process(&block(100, 100), at_tempo(2.0)).unwrap();

        assert_eq!(stretched.position, 100.0);
    }

    // nornheim: SOFT-63/AC3
    #[test]
    fn blocks_at_a_tempo_that_changes_come_back_as_the_model_works_them_out() {
        let runtime = runtime();
        let mut instance = stretcher(&runtime, 0);
        let mut reference = model::Stretcher::new(2);
        let first = block(0, 64);
        let second = block(64, 64);
        instance.process(&first, at_tempo(0.5)).unwrap();
        reference.process(&first, 0.5);

        let stretched = instance.process(&second, at_tempo(2.0)).unwrap();

        assert_eq!(stretched, of_model(reference.process(&second, 2.0)));
    }

    // nornheim: SOFT-63/AC2
    #[test]
    fn draining_gives_the_frames_held_back_until_a_block_of_none() {
        let runtime = runtime();
        let hold = model::DRAIN_FRAMES + 100;
        let mut instance = stretcher(&runtime, hold as i32);
        instance.process(&block(0, 512), UNCHANGED).unwrap();

        let mut drained = Vec::new();
        loop {
            let stretched = instance.drain(UNCHANGED).unwrap();
            if stretched.samples.is_empty() {
                break;
            }
            drained.push(stretched.samples.len() / 2);
        }

        assert_eq!(drained, [model::DRAIN_FRAMES, 100]);
    }

    // nornheim: SOFT-63/AC2
    #[test]
    fn frames_drained_are_the_last_frames_of_the_input() {
        let runtime = runtime();
        let mut instance = stretcher(&runtime, 100);
        instance.process(&block(0, 512), UNCHANGED).unwrap();

        let stretched = instance.drain(UNCHANGED).unwrap();

        assert_eq!(
            stretched,
            Stretched {
                samples: block(412, 100),
                position: 412.0
            }
        );
    }

    // nornheim: SOFT-63/AC2
    #[test]
    fn input_after_a_reset_is_counted_from_the_start() {
        let runtime = runtime();
        let mut instance = stretcher(&runtime, 0);
        instance.process(&block(0, 100), UNCHANGED).unwrap();
        instance.reset().unwrap();

        let stretched = instance.process(&block(100, 100), UNCHANGED).unwrap();

        assert_eq!(stretched.position, 0.0);
    }

    // nornheim: SOFT-63/AC2
    #[test]
    fn frames_held_back_are_forgotten_at_a_reset() {
        let runtime = runtime();
        let mut instance = stretcher(&runtime, 100);
        instance.process(&block(0, 512), UNCHANGED).unwrap();
        instance.reset().unwrap();

        let stretched = instance.drain(UNCHANGED).unwrap();

        assert_eq!(stretched.samples, Vec::<f32>::new());
    }

    // nornheim: SOFT-63/AC4
    #[test]
    fn block_that_is_part_of_a_frame_is_returned_as_malformed_naming_its_length() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, Mode::PartFrame);

        let result = instance.process(&block(0, 100), UNCHANGED);

        assert_eq!(
            result,
            Err(StretchError::MalformedBlock(Malformed::PartFrame {
                samples: 199,
                channels: 2
            }))
        );
    }

    // nornheim: SOFT-63/AC4
    #[test]
    fn block_of_far_more_frames_than_the_tempo_allows_is_returned_as_malformed() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, Mode::TooManyFrames);

        let result = instance.process(&block(0, 100), at_tempo(0.5));

        assert_eq!(
            result,
            Err(StretchError::MalformedBlock(Malformed::TooManyFrames {
                // The block stretched to twice its length, many times over.
                frames: 200 * TOO_MANY_TIMES as u64,
                // Twice the input at half tempo, and a block of slack.
                allowed: 200 + 512,
            }))
        );
    }

    // nornheim: SOFT-63/AC5
    #[test]
    fn position_before_that_of_the_block_before_is_returned_as_malformed_naming_both() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, Mode::Good);
        instance.process(&block(0, 100), UNCHANGED).unwrap();
        instance.process(&block(100, 100), UNCHANGED).unwrap();
        instance
            .set_param(
                PARAM_MODE,
                ParamValue::Choice(Mode::PositionBackwards.choice()),
            )
            .unwrap();

        let result = instance.process(&block(200, 100), UNCHANGED);

        assert_eq!(
            result,
            Err(StretchError::MalformedBlock(Malformed::PositionBackwards {
                position: 0.0,
                previous: 100.0
            }))
        );
    }

    // nornheim: SOFT-63/AC5
    #[test]
    fn position_beyond_the_input_given_is_returned_as_malformed_naming_both() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, Mode::PositionBeyond);

        let result = instance.process(&block(0, 100), UNCHANGED);

        assert_eq!(
            result,
            Err(StretchError::MalformedBlock(
                Malformed::PositionBeyondInput {
                    position: 100.0 + BEYOND_BY,
                    given: 100
                }
            ))
        );
    }

    // nornheim: SOFT-63/AC6
    #[test]
    fn samples_that_are_not_finite_come_back_as_silence() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, Mode::NonFinite);

        let stretched = instance.process(&block(0, 100), UNCHANGED).unwrap();

        assert_eq!(stretched.samples, vec![0.0; 200]);
    }

    // nornheim: SOFT-63/AC6
    #[test]
    fn samples_that_are_not_finite_are_counted() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, Mode::NonFinite);

        instance.process(&block(0, 100), UNCHANGED).unwrap();

        assert_eq!(instance.sanitized_samples(), 200);
    }

    // nornheim: SOFT-63/AC7
    #[test]
    fn call_that_does_not_return_is_interrupted_at_its_time_limit() {
        let runtime = runtime();
        let limit = Duration::from_millis(50);
        let mut instance = faulty_within(
            &runtime,
            Mode::Hang,
            StretcherTimeLimits {
                process: limit,
                ..StretcherTimeLimits::default()
            },
        );

        let result = instance.process(&block(0, 100), UNCHANGED);

        assert_eq!(
            result,
            Err(StretchError::Failed(Failure::TimeLimit { limit }))
        );
    }

    // nornheim: SOFT-63/AC7
    #[test]
    fn stretcher_that_traps_is_reported_as_trapped() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, Mode::Trap);

        let result = instance.process(&block(0, 100), UNCHANGED);

        assert!(matches!(
            result,
            Err(StretchError::Failed(Failure::Trap(_)))
        ));
    }

    // nornheim: SOFT-63/AC7
    #[test]
    fn call_after_a_trap_returns_the_trap_again() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, Mode::Trap);
        let first = instance.process(&block(0, 100), UNCHANGED);

        let second = instance.reset();

        assert_eq!(second.err(), first.err());
    }

    // nornheim: SOFT-63/AC8
    #[test]
    fn error_the_stretcher_reports_is_returned_with_its_text() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, Mode::Error);

        let result = instance.process(&block(0, 100), UNCHANGED);

        assert_eq!(
            result,
            Err(StretchError::Plugin(PluginError::Failed(ERROR_TEXT.into())))
        );
    }

    // nornheim: SOFT-63/AC8
    #[test]
    fn stretcher_in_slow_mode_takes_longer_the_more_work_it_is_set() {
        let runtime = runtime();
        let mut instance = prepared(
            &runtime,
            Fixture::FaultyStretcher,
            &[
                ParamValue::Choice(Mode::Slow.choice()),
                ParamValue::Integer(20_000),
            ],
            StretcherTimeLimits::default(),
        );
        let input = block(0, 512);
        let started = Instant::now();
        instance.process(&input, UNCHANGED).unwrap();
        let with_work = started.elapsed();
        instance
            .set_param(PARAM_MODE, ParamValue::Choice(Mode::Good.choice()))
            .unwrap();

        let started = Instant::now();
        instance.process(&input, UNCHANGED).unwrap();
        let without = started.elapsed();

        assert!(
            with_work > without * 4,
            "{with_work:?} with work, {without:?} without"
        );
    }

    // nornheim: SOFT-63
    #[test]
    fn tempo_of_nothing_is_refused_naming_the_rate() {
        let runtime = runtime();
        let mut instance = stretcher(&runtime, 0);

        let result = instance.process(&block(0, 100), at_tempo(0.0));

        assert_eq!(
            result,
            Err(StretchError::InvalidRate {
                tempo: 0.0,
                pitch: 1.0
            })
        );
    }

    // nornheim: SOFT-63
    #[test]
    fn block_longer_than_the_stretcher_was_prepared_for_is_refused_naming_the_limit() {
        let runtime = runtime();
        let mut instance = stretcher(&runtime, 0);

        let result = instance.process(&block(0, 513), UNCHANGED);

        assert_eq!(
            result,
            Err(StretchError::InvalidInput {
                samples: 1026,
                channels: 2,
                max_block_frames: 512
            })
        );
    }

    // nornheim: SOFT-63/AC9
    #[test]
    fn calls_of_a_stretcher_are_counted_in_the_diagnostics_kept_for_its_plugin() {
        let runtime = runtime();
        let mut instance = stretcher(&runtime, 0);
        instance.process(&block(0, 100), UNCHANGED).unwrap();
        instance.process(&block(100, 100), UNCHANGED).unwrap();

        let diagnostics = runtime.diagnostics_of(Fixture::Stretcher.id()).unwrap();

        assert_eq!(diagnostics.snapshot().calls, 2);
    }

    // nornheim: SOFT-63/AC9
    #[test]
    fn failure_of_a_stretcher_is_kept_in_the_diagnostics_of_its_plugin() {
        let runtime = runtime();
        let limit = Duration::from_millis(50);
        let mut instance = faulty_within(
            &runtime,
            Mode::Hang,
            StretcherTimeLimits {
                process: limit,
                ..StretcherTimeLimits::default()
            },
        );
        let _ = instance.process(&block(0, 100), UNCHANGED);

        let diagnostics = runtime
            .diagnostics_of(Fixture::FaultyStretcher.id())
            .unwrap();

        assert_eq!(
            diagnostics.snapshot().failure,
            Some(Failure::TimeLimit { limit })
        );
    }
}
