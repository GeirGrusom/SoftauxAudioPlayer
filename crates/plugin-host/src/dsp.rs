//! One DSP plugin instance, prepared for an output format.
//!
//! `process` is the call the render thread makes for every block, so it is
//! made in the way the allocation prototype established (SOFT-3): through a
//! function declared here by hand, whose result is a view of the block in the
//! plugin's memory, copied into the buffer the caller already owns. The
//! binding Wasmtime generates would allocate a vector for every block.
//!
//! Once prepared, an instance may not grow its memory. A plugin that asks for
//! more fails.

use std::time::{Duration, Instant};

use wasmtime::component::{Component, ComponentType, Lift, TypedFunc, WasmList};

use crate::bindings::dsp_plugin::DspPlugin;
pub use crate::bindings::dsp_plugin::exports::softaux::plugin::dsp::{StreamConfig, StreamInfo};
pub use crate::bindings::types::{ParamChange, ParamValue, PluginError};
use crate::component::HOST_API;
use crate::host_state::Phase;
use crate::sandbox::{Failure, InstanceConfig, PluginRuntime, Sandbox};

/// The largest state blob accepted from or given to a plugin, in bytes.
pub const STATE_LIMIT: usize = 1024 * 1024;

/// How long the calls other than `process` may take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DspTimeLimits {
    pub prepare: Duration,
    /// `reset`, `save-state` and `load-state`.
    pub control: Duration,
}

impl Default for DspTimeLimits {
    fn default() -> Self {
        Self {
            prepare: Duration::from_secs(5),
            control: Duration::from_secs(2),
        }
    }
}

/// Why an instance could not be prepared.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PrepareError {
    /// The plugin cannot work with the format or the parameters it was given.
    #[error("the plugin could not prepare: {0:?}")]
    Plugin(PluginError),
    #[error(transparent)]
    Failed(#[from] Failure),
}

/// Why a state could not be saved or loaded.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum StateError {
    #[error("the state is {size} bytes; the limit is {limit} bytes")]
    TooLarge { size: usize, limit: usize },
    #[error("the plugin refused the state: {0:?}")]
    Plugin(PluginError),
    #[error(transparent)]
    Failed(#[from] Failure),
}

/// What became of a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockOutcome {
    /// The block holds the plugin's output.
    Processed,
    /// The plugin returned samples that were not finite. The block was
    /// replaced with silence.
    SilencedNonFinite { samples: usize },
    /// The plugin returned another number of frames than it was given, or
    /// left some of them unread, where as many were asked for as were given.
    /// The block was replaced with silence.
    SilencedWrongLength { returned: usize },
    /// The plugin returned samples that are not whole frames. The block was
    /// replaced with silence.
    SilencedPartFrame { returned: usize },
    /// The plugin returned more frames than there is room for. The block
    /// was replaced with silence.
    SilencedTooManyFrames { returned: usize, room: usize },
    /// The plugin said it read more frames than it was given. The block was
    /// replaced with silence.
    SilencedReadBeyondInput { read: usize, given: usize },
}

/// What a plugin made of a block that it may give back at another length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Processed {
    pub outcome: BlockOutcome,
    /// Frames of the block the plugin read, from its start. All of them
    /// when the block was replaced with silence.
    pub frames_read: usize,
    /// Frames the buffer now holds. As many as were given when the block
    /// was replaced with silence.
    pub frames_written: usize,
}

/// What `process` returns, as it lies in the plugin's memory.
#[derive(ComponentType, Lift)]
#[component(record)]
struct Returned {
    samples: WasmList<f32>,
    #[component(name = "frames-read")]
    frames_read: u32,
}

type ProcessFunc = TypedFunc<(&'static [f32], &'static [ParamChange]), (Returned,)>;

/// A prepared DSP plugin instance.
pub struct DspInstance {
    sandbox: Sandbox,
    plugin: DspPlugin,
    process: ProcessFunc,
    info: StreamInfo,
    channels: usize,
    max_output_frames: usize,
    times: DspTimeLimits,
}

impl DspInstance {
    /// Creates an instance of `component` and prepares it for `stream` with
    /// the current value of every parameter, in manifest order.
    pub fn prepare(
        runtime: &PluginRuntime,
        component: &Component,
        config: InstanceConfig,
        stream: StreamConfig,
        params: &[ParamValue],
        times: DspTimeLimits,
    ) -> Result<Self, PrepareError> {
        let instantiation = |error: wasmtime::Error| Failure::Instantiation(format!("{error:#}"));
        let mut sandbox = runtime.instantiate(component, config)?;
        let instance = *sandbox.instance();
        let plugin = DspPlugin::new(sandbox.store_mut(), &instance).map_err(instantiation)?;

        let interface_name = format!("softaux:plugin/dsp@{HOST_API}.0");
        let missing = || Failure::Instantiation("the component has no dsp.process".to_owned());
        let interface = instance
            .get_export_index(sandbox.store_mut(), None, &interface_name)
            .ok_or_else(missing)?;
        let function = instance
            .get_export_index(sandbox.store_mut(), Some(&interface), "process")
            .ok_or_else(missing)?;
        let process: ProcessFunc = instance
            .get_typed_func(sandbox.store_mut(), function)
            .map_err(instantiation)?;

        let info = sandbox
            .call(Phase::Setup, times.prepare, |store, _| {
                plugin
                    .softaux_plugin_dsp()
                    .call_prepare(store, stream, params)
            })?
            .map_err(PrepareError::Plugin)?;

        // From here on the plugin has what it needs. Asking for more is a
        // violation of the contract.
        sandbox.set_memory_frozen(true);
        Ok(Self {
            sandbox,
            plugin,
            process,
            info,
            channels: stream.channels.max(1) as usize,
            max_output_frames: stream.max_output_frames.max(stream.max_block_frames) as usize,
            times,
        })
    }

    /// The latency and tail the plugin reported when prepared.
    pub fn info(&self) -> StreamInfo {
        self.info
    }

    /// The most frames the plugin was told it may return from one call.
    pub fn max_output_frames(&self) -> usize {
        self.max_output_frames
    }

    /// Processes one block in place, where as many frames are wanted back as
    /// are given. `block` holds the samples channel after channel. `limit`
    /// is how long the call may take.
    ///
    /// On success the block holds finite samples: the plugin's output, or
    /// silence when the plugin's output could not be used, which it cannot
    /// when it is of another length than the block. This makes no allocation
    /// on the host side.
    pub fn process(
        &mut self,
        block: &mut [f32],
        changes: &[ParamChange],
        limit: Duration,
    ) -> Result<BlockOutcome, Failure> {
        let frames = block.len() / self.channels;
        let processed = self.process_frames(block, frames, changes, limit)?;
        if processed.outcome == BlockOutcome::Processed
            && (processed.frames_read, processed.frames_written) != (frames, frames)
        {
            self.sandbox.diagnostics().count_silenced_block();
            block.fill(0.0);
            return Ok(BlockOutcome::SilencedWrongLength {
                returned: processed.frames_written * self.channels,
            });
        }
        Ok(processed.outcome)
    }

    /// Gives the plugin the first `frames` frames of `buffer`, channel after
    /// channel, and leaves in their place the frames it returned, laid out
    /// the same way: as many as the plugin chose, up to what `buffer` has
    /// room for. Says how many frames the plugin read and how many the
    /// buffer now holds. `limit` is how long the call may take.
    ///
    /// The frames the plugin did not read are the caller's to give again.
    /// What the plugin says is checked before it is returned: when it cannot
    /// be true, or its samples are not finite, the frames given are replaced
    /// with silence and counted as read. This makes no allocation on the
    /// host side.
    pub fn process_frames(
        &mut self,
        buffer: &mut [f32],
        frames: usize,
        changes: &[ParamChange],
        limit: Duration,
    ) -> Result<Processed, Failure> {
        let channels = self.channels;
        let given = frames * channels;
        debug_assert!(given <= buffer.len());
        let process = &self.process;
        let start = Instant::now();
        let processed = self.sandbox.call(Phase::RealTime, limit, |store, _| {
            let (returned,) = process.call(&mut *store, (&buffer[..given], changes))?;
            let silenced = |outcome| Processed {
                outcome,
                frames_read: frames,
                frames_written: frames,
            };
            let length = returned.samples.len();
            if !length.is_multiple_of(channels) {
                return Ok(silenced(BlockOutcome::SilencedPartFrame {
                    returned: length,
                }));
            }
            if length > buffer.len() {
                return Ok(silenced(BlockOutcome::SilencedTooManyFrames {
                    returned: length / channels,
                    room: buffer.len() / channels,
                }));
            }
            let read = returned.frames_read as usize;
            if read > frames {
                return Ok(silenced(BlockOutcome::SilencedReadBeyondInput {
                    read,
                    given: frames,
                }));
            }
            let mut non_finite = 0;
            for (destination, sample) in buffer.iter_mut().zip(returned.samples.iter(&mut *store)?)
            {
                let sample = sample?;
                non_finite += usize::from(!sample.is_finite());
                *destination = sample;
            }
            Ok(if non_finite == 0 {
                Processed {
                    outcome: BlockOutcome::Processed,
                    frames_read: read,
                    frames_written: length / channels,
                }
            } else {
                silenced(BlockOutcome::SilencedNonFinite {
                    samples: non_finite,
                })
            })
        })?;
        let diagnostics = self.sandbox.diagnostics();
        diagnostics.record_call(start.elapsed());
        match processed.outcome {
            BlockOutcome::Processed => {}
            BlockOutcome::SilencedNonFinite { samples } => {
                diagnostics.count_sanitized_samples(samples as u64);
                diagnostics.count_silenced_block();
                buffer[..given].fill(0.0);
            }
            _ => {
                diagnostics.count_silenced_block();
                buffer[..given].fill(0.0);
            }
        }
        Ok(processed)
    }

    /// Clears the plugin's delay lines and filter history, as after a seek.
    pub fn reset(&mut self) -> Result<(), Failure> {
        let plugin = &self.plugin;
        self.sandbox
            .call(Phase::Running, self.times.control, |store, _| {
                plugin.softaux_plugin_dsp().call_reset(store)
            })
    }

    /// Runs a call that is not on the audio path, during which the plugin may
    /// allocate.
    fn control<R>(
        &mut self,
        call: impl FnOnce(
            &mut wasmtime::Store<crate::host_state::HostState>,
            &DspPlugin,
        ) -> wasmtime::Result<R>,
    ) -> Result<R, Failure> {
        let plugin = &self.plugin;
        self.sandbox.set_memory_frozen(false);
        let result = self
            .sandbox
            .call(Phase::Running, self.times.control, |store, _| {
                call(store, plugin)
            });
        self.sandbox.set_memory_frozen(true);
        result
    }

    /// The plugin's opaque state. Not to be called while the instance is in
    /// use on the render thread.
    pub fn save_state(&mut self) -> Result<Vec<u8>, StateError> {
        let state =
            self.control(|store, plugin| plugin.softaux_plugin_dsp().call_save_state(store))?;
        if state.len() > STATE_LIMIT {
            return Err(StateError::TooLarge {
                size: state.len(),
                limit: STATE_LIMIT,
            });
        }
        Ok(state)
    }

    /// Gives the plugin a state it saved earlier.
    pub fn load_state(&mut self, state: &[u8]) -> Result<(), StateError> {
        if state.len() > STATE_LIMIT {
            return Err(StateError::TooLarge {
                size: state.len(),
                limit: STATE_LIMIT,
            });
        }
        self.control(|store, plugin| plugin.softaux_plugin_dsp().call_load_state(store, state))?
            .map_err(StateError::Plugin)
    }

    /// The sandbox, for diagnostics.
    pub fn sandbox(&self) -> &Sandbox {
        &self.sandbox
    }
}

#[cfg(test)]
mod tests {
    use softaux_test_fixtures::Fixture;
    use softaux_test_fixtures::model::{faulty_dsp, gain};

    use super::*;
    use crate::engine;
    use crate::host_state::Assets;
    use crate::manifest::PluginKind;

    const LIMIT: Duration = Duration::from_secs(5);
    const MONO: StreamConfig = StreamConfig {
        sample_rate: 48_000,
        channels: 1,
        max_block_frames: 512,
        max_output_frames: 512,
    };

    fn runtime() -> PluginRuntime {
        PluginRuntime::new(engine::new().unwrap()).unwrap()
    }

    fn prepare(
        runtime: &PluginRuntime,
        fixture: Fixture,
        stream: StreamConfig,
        params: &[ParamValue],
    ) -> Result<DspInstance, PrepareError> {
        let component = Component::new(runtime.engine(), fixture.component()).unwrap();
        DspInstance::prepare(
            runtime,
            &component,
            InstanceConfig {
                kind: PluginKind::Dsp,
                plugin: None,
                memory_ceiling: 64 * 1024 * 1024,
                assets: Assets::none(),
            },
            stream,
            params,
            DspTimeLimits::default(),
        )
    }

    fn gain_at(runtime: &PluginRuntime, gain: f32) -> DspInstance {
        prepare(runtime, Fixture::Gain, MONO, &[ParamValue::Number(gain)]).unwrap()
    }

    fn faulty(runtime: &PluginRuntime, mode: faulty_dsp::Mode) -> DspInstance {
        prepare(
            runtime,
            Fixture::FaultyDsp,
            MONO,
            &[ParamValue::Choice(mode.choice())],
        )
        .unwrap()
    }

    fn ramp(frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|frame| (frame + 1) as f32 / 1024.0)
            .collect()
    }

    fn processed(instance: &mut DspInstance, input: &[f32], changes: &[ParamChange]) -> Vec<f32> {
        let mut block = input.to_vec();
        instance.process(&mut block, changes, LIMIT).unwrap();
        block
    }

    // nornheim: SOFT-10/AC1
    #[test]
    fn prepared_instance_reports_the_plugins_latency_and_tail() {
        let runtime = runtime();

        let info = gain_at(&runtime, 1.0).info();

        assert_eq!(
            info,
            StreamInfo {
                latency_frames: gain::LATENCY_FRAMES as u32,
                tail_frames: gain::TAIL_FRAMES as u32,
            }
        );
    }

    // nornheim: SOFT-10
    #[test]
    fn process_replaces_the_block_with_the_plugins_output() {
        let runtime = runtime();
        let mut instance = gain_at(&runtime, 0.5);

        let output = processed(&mut instance, &ramp(256), &[]);

        assert_eq!(output, gain::reference(&ramp(256), 1, 0.5));
    }

    // nornheim: SOFT-10
    #[test]
    fn process_of_a_stereo_block_handles_each_channel_separately() {
        let runtime = runtime();
        let stereo = StreamConfig {
            channels: 2,
            ..MONO
        };
        let mut instance =
            prepare(&runtime, Fixture::Gain, stereo, &[ParamValue::Number(2.0)]).unwrap();
        let mut input = ramp(200);
        input.extend(vec![0.25; 200]);

        let output = processed(&mut instance, &input, &[]);

        assert_eq!(output, gain::reference(&input, 2, 2.0));
    }

    // nornheim: SOFT-10/AC7
    #[test]
    fn instance_prepared_on_one_thread_processes_on_another() {
        let runtime = runtime();
        let mut instance = gain_at(&runtime, 0.5);

        let output = std::thread::spawn(move || processed(&mut instance, &ramp(256), &[]))
            .join()
            .unwrap();

        assert_eq!(output, gain::reference(&ramp(256), 1, 0.5));
    }

    // nornheim: SOFT-10/AC10
    #[test]
    fn parameter_change_takes_effect_at_its_frame_offset() {
        let runtime = runtime();
        let mut instance = gain_at(&runtime, 1.0);
        let change = ParamChange {
            param: 0,
            value: ParamValue::Number(0.5),
            offset: 100,
        };

        let output = processed(&mut instance, &ramp(256), &[change]);

        let unity = gain::reference(&ramp(256), 1, 1.0);
        let expected: Vec<f32> = unity
            .iter()
            .enumerate()
            .map(|(frame, sample)| if frame < 100 { *sample } else { *sample * 0.5 })
            .collect();
        assert_eq!(output, expected);
    }

    // nornheim: SOFT-10
    #[test]
    fn parameter_change_stays_in_force_for_the_next_block() {
        let runtime = runtime();
        let mut instance = gain_at(&runtime, 1.0);
        let change = ParamChange {
            param: 0,
            value: ParamValue::Number(0.5),
            offset: 0,
        };
        let first = processed(&mut instance, &ramp(256), &[change]);

        let second = processed(&mut instance, &ramp(256), &[]);

        let mut both = ramp(256);
        both.extend(ramp(256));
        assert_eq!([first, second].concat(), gain::reference(&both, 1, 0.5));
    }

    // nornheim: SOFT-10
    #[test]
    fn output_after_reset_is_that_of_a_freshly_prepared_instance() {
        let runtime = runtime();
        let mut instance = gain_at(&runtime, 1.0);
        processed(&mut instance, &ramp(256), &[]);

        instance.reset().unwrap();
        let output = processed(&mut instance, &ramp(256), &[]);

        assert_eq!(output, gain::reference(&ramp(256), 1, 1.0));
    }

    // nornheim: SOFT-10/AC11
    #[test]
    fn fresh_instance_given_a_saved_state_continues_with_the_same_output() {
        let runtime = runtime();
        let mut original = gain_at(&runtime, 1.0);
        processed(&mut original, &ramp(256), &[]);
        let state = original.save_state().unwrap();
        let mut restored = gain_at(&runtime, 1.0);

        restored.load_state(&state).unwrap();

        assert_eq!(
            processed(&mut restored, &ramp(256), &[]),
            processed(&mut original, &ramp(256), &[])
        );
    }

    // nornheim: SOFT-10
    #[test]
    fn state_the_plugin_does_not_recognise_is_refused_with_the_plugins_error() {
        let runtime = runtime();
        let mut instance = gain_at(&runtime, 1.0);

        assert_eq!(
            instance.load_state(&[1, 2, 3]),
            Err(StateError::Plugin(PluginError::BadState(
                "not a state of this plugin at this channel count".into()
            )))
        );
    }

    // nornheim: SOFT-10/AC11
    #[test]
    fn state_over_the_size_limit_is_refused_naming_size_and_limit() {
        let runtime = runtime();
        let mut instance = gain_at(&runtime, 1.0);

        assert_eq!(
            instance.load_state(&vec![0; STATE_LIMIT + 1]),
            Err(StateError::TooLarge {
                size: STATE_LIMIT + 1,
                limit: STATE_LIMIT,
            })
        );
    }

    // nornheim: SOFT-10/AC12
    #[test]
    fn plugin_that_cannot_prepare_yields_its_reason() {
        let runtime = runtime();

        let result = prepare(&runtime, Fixture::Gain, MONO, &[]);

        assert_eq!(
            result.err(),
            Some(PrepareError::Plugin(PluginError::Failed(
                "parameter 0 must be a number".into()
            )))
        );
    }

    // nornheim: SOFT-10/AC9
    #[test]
    fn plugin_asking_for_memory_while_processing_fails_as_memory_growth() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::GrowMemory);

        let result = instance.process(&mut ramp(64), &[], LIMIT);

        assert!(matches!(
            result,
            Err(Failure::MemoryGrowthWhileProcessing { .. })
        ));
    }

    // nornheim: SOFT-10
    #[test]
    fn block_of_non_finite_output_is_reported_with_the_number_of_samples() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::NonFinite);

        let outcome = instance.process(&mut ramp(64), &[], LIMIT);

        assert_eq!(outcome, Ok(BlockOutcome::SilencedNonFinite { samples: 64 }));
    }

    // nornheim: SOFT-10
    #[test]
    fn block_of_non_finite_output_is_replaced_with_silence() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::NonFinite);

        let output = processed(&mut instance, &ramp(64), &[]);

        assert_eq!(output, [0.0; 64]);
    }

    // nornheim: SOFT-10
    #[test]
    fn block_returned_with_the_wrong_length_is_reported_with_that_length() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::WrongLength);

        let outcome = instance.process(&mut ramp(64), &[], LIMIT);

        assert_eq!(
            outcome,
            Ok(BlockOutcome::SilencedWrongLength { returned: 63 })
        );
    }

    // nornheim: SOFT-10
    #[test]
    fn block_returned_with_the_wrong_length_is_replaced_with_silence() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::WrongLength);

        let output = processed(&mut instance, &ramp(64), &[]);

        assert_eq!(output, [0.0; 64]);
    }

    // nornheim: SOFT-11
    #[test]
    fn diagnostics_count_one_call_per_block_processed() {
        let runtime = runtime();
        let mut instance = gain_at(&runtime, 1.0);
        for _ in 0..5 {
            processed(&mut instance, &ramp(64), &[]);
        }

        assert_eq!(instance.sandbox().diagnostics().snapshot().calls, 5);
    }

    // nornheim: SOFT-11/AC1
    #[test]
    fn diagnostics_count_a_silenced_block_and_its_non_finite_samples() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::NonFinite);
        processed(&mut instance, &ramp(64), &[]);

        let snapshot = instance.sandbox().diagnostics().snapshot();

        assert_eq!(
            (snapshot.silenced_blocks, snapshot.sanitized_samples),
            (1, 64)
        );
    }

    // nornheim: SOFT-11/AC3
    #[test]
    fn diagnostics_are_readable_from_another_thread_while_the_instance_processes() {
        let runtime = runtime();
        let mut instance = gain_at(&runtime, 1.0);
        let diagnostics = instance.sandbox().diagnostics().clone();

        std::thread::spawn(move || {
            for _ in 0..3 {
                processed(&mut instance, &ramp(64), &[]);
            }
        })
        .join()
        .unwrap();

        assert_eq!(diagnostics.snapshot().calls, 3);
    }

    // nornheim: SOFT-8/AC9
    #[test]
    fn process_call_that_traps_fails_the_instance() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::Trap);

        let result = instance.process(&mut ramp(64), &[], LIMIT);

        assert!(matches!(result, Err(Failure::Trap(_))));
    }

    // nornheim: SOFT-8/AC8
    #[test]
    fn process_call_that_does_not_return_fails_with_its_time_limit() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::Hang);
        let limit = Duration::from_millis(30);

        let result = instance.process(&mut ramp(64), &[], limit);

        assert_eq!(result, Err(Failure::TimeLimit { limit }));
    }

    #[test]
    fn mode_changed_with_a_block_makes_a_well_behaved_instance_fail() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::Good);
        processed(&mut instance, &ramp(64), &[]);
        let trap = ParamChange {
            param: faulty_dsp::PARAM_MODE,
            value: ParamValue::Choice(faulty_dsp::Mode::Trap.choice()),
            offset: 0,
        };

        let result = instance.process(&mut ramp(64), &[trap], LIMIT);

        assert!(matches!(result, Err(Failure::Trap(_))));
    }

    // Blocks that come back at another length.

    const STEREO: StreamConfig = StreamConfig {
        channels: 2,
        ..MONO
    };

    fn faulty_stereo(runtime: &PluginRuntime, mode: faulty_dsp::Mode) -> DspInstance {
        prepare(
            runtime,
            Fixture::FaultyDsp,
            STEREO,
            &[ParamValue::Choice(mode.choice())],
        )
        .unwrap()
    }

    // nornheim: SOFT-73/AC1
    #[test]
    fn plugin_that_gives_back_what_it_is_given_is_said_to_have_read_and_written_every_frame() {
        let runtime = runtime();
        let mut instance = gain_at(&runtime, 0.5);
        let mut block = ramp(64);

        let processed = instance.process_frames(&mut block, 64, &[], LIMIT);

        assert_eq!(
            processed,
            Ok(Processed {
                outcome: BlockOutcome::Processed,
                frames_read: 64,
                frames_written: 64,
            })
        );
    }

    // nornheim: SOFT-73/AC1
    #[test]
    fn plugin_that_reads_half_of_a_block_is_said_to_have_read_that_many_frames() {
        let runtime = runtime();
        let mut instance = faulty_stereo(&runtime, faulty_dsp::Mode::HalfTempo);
        let mut block = ramp(2 * 64);

        let processed = instance.process_frames(&mut block, 64, &[], LIMIT).unwrap();

        assert_eq!((processed.frames_read, processed.frames_written), (32, 64));
    }

    // nornheim: SOFT-73/AC1
    #[test]
    fn frames_a_plugin_returns_lie_in_the_buffer_channel_after_channel() {
        let runtime = runtime();
        let mut instance = faulty_stereo(&runtime, faulty_dsp::Mode::HalfTempo);
        let input = ramp(2 * 64);
        let mut block = input.clone();

        let processed = instance.process_frames(&mut block, 64, &[], LIMIT).unwrap();

        let (_, expected) = faulty_dsp::half_tempo(&input, 2);
        assert_eq!(block[..processed.frames_written * 2], expected);
    }

    // nornheim: SOFT-73/AC1
    #[test]
    fn fewer_frames_than_the_buffer_has_room_for_are_given_as_a_block_of_that_many() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::HalfTempo);
        // Room for 512 frames, of which 10 are given.
        let mut buffer = vec![0.0; 512];
        buffer[..10].copy_from_slice(&ramp(10));

        let processed = instance
            .process_frames(&mut buffer, 10, &[], LIMIT)
            .unwrap();

        assert_eq!((processed.frames_read, processed.frames_written), (5, 10));
    }

    // nornheim: SOFT-73/AC2
    #[test]
    fn plugin_that_says_it_read_more_than_it_was_given_is_reported_with_both_numbers() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::ReadTooMany);
        let mut block = ramp(64);

        let processed = instance.process_frames(&mut block, 64, &[], LIMIT).unwrap();

        assert_eq!(
            processed.outcome,
            BlockOutcome::SilencedReadBeyondInput {
                read: 65,
                given: 64
            }
        );
    }

    // nornheim: SOFT-73/AC2
    #[test]
    fn block_of_a_plugin_that_says_it_read_more_than_it_was_given_is_replaced_with_silence() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::ReadTooMany);
        let mut block = ramp(64);

        instance.process_frames(&mut block, 64, &[], LIMIT).unwrap();

        assert_eq!(block, vec![0.0; 64]);
    }

    // nornheim: SOFT-73/AC3
    #[test]
    fn plugin_that_returns_more_frames_than_there_is_room_for_is_reported_with_both_numbers() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::TooManyFrames);
        // As much room as the plugin was told it may fill.
        let mut buffer = vec![0.25; 512];

        let processed = instance
            .process_frames(&mut buffer, 64, &[], LIMIT)
            .unwrap();

        assert_eq!(
            processed.outcome,
            BlockOutcome::SilencedTooManyFrames {
                returned: 513,
                room: 512
            }
        );
    }

    // nornheim: SOFT-73/AC3
    #[test]
    fn silenced_block_is_counted_as_read_and_written_in_full() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::TooManyFrames);
        let mut buffer = vec![0.25; 512];

        let processed = instance
            .process_frames(&mut buffer, 64, &[], LIMIT)
            .unwrap();

        assert_eq!((processed.frames_read, processed.frames_written), (64, 64));
    }

    // nornheim: SOFT-73/AC3
    #[test]
    fn plugin_that_returns_part_of_a_frame_is_reported_with_the_samples_it_returned() {
        let runtime = runtime();
        // One sample short of 64 frames of two channels.
        let mut instance = faulty_stereo(&runtime, faulty_dsp::Mode::WrongLength);
        let mut block = ramp(2 * 64);

        let processed = instance.process_frames(&mut block, 64, &[], LIMIT).unwrap();

        assert_eq!(
            processed.outcome,
            BlockOutcome::SilencedPartFrame { returned: 127 }
        );
    }

    // nornheim: SOFT-73/AC1
    #[test]
    fn block_wanted_back_at_its_own_length_and_given_back_at_another_is_replaced_with_silence() {
        let runtime = runtime();
        let mut instance = faulty(&runtime, faulty_dsp::Mode::HalfTempo);
        // An odd number of frames: half of them twice are one fewer.
        let mut block = ramp(63);

        instance.process(&mut block, &[], LIMIT).unwrap();

        assert_eq!(block, vec![0.0; 63]);
    }
}
