//! Plugin instances: one sandbox each.
//!
//! An instance lives in its own Wasmtime store with a memory ceiling, and
//! every call into it has a time limit. A plugin that traps, runs over its
//! time or over its memory fails: the call returns the reason, the instance
//! is marked failed and takes no further calls, and nothing else is affected.
//! Other instances, including other instances of the same plugin, carry on.
//!
//! A store is owned by one thread at a time. A [`Sandbox`] can be moved to
//! another thread but not shared.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use wasmtime::component::{Component, HasSelf, Instance, Linker};
use wasmtime::{Engine, Store, Trap};

use crate::bindings::{host, io};
use crate::catalog::ValidatedPlugin;
use crate::diagnostics::Diagnostics;
use crate::host_state::{Assets, HostState, MemoryDenied, Phase};
use crate::manifest::{Manifest, PluginKind};
use crate::package::PackageLimits;

/// How often the engine's epoch advances. Time limits are counted in these.
pub const TICK: Duration = Duration::from_millis(1);

/// How long instantiating a component may take.
const INSTANTIATION_LIMIT: Duration = Duration::from_secs(2);

const MIB: usize = 1024 * 1024;

/// How much linear memory an instance may have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryPolicy {
    /// The ceiling when the manifest asks for none, per kind.
    pub decoder_default_mib: u32,
    pub dsp_default_mib: u32,
    pub visualizer_default_mib: u32,
    /// The most a manifest can ask for, per kind.
    pub decoder_cap_mib: u32,
    pub dsp_cap_mib: u32,
    pub visualizer_cap_mib: u32,
}

impl Default for MemoryPolicy {
    fn default() -> Self {
        Self {
            decoder_default_mib: 64,
            dsp_default_mib: 64,
            visualizer_default_mib: 256,
            decoder_cap_mib: 512,
            dsp_cap_mib: 512,
            visualizer_cap_mib: 1024,
        }
    }
}

impl MemoryPolicy {
    /// The ceiling in bytes for a plugin with this manifest: what it asks for,
    /// or the default for its kind, and never more than the cap for its kind.
    pub fn ceiling(&self, manifest: &Manifest) -> usize {
        let (default, cap) = match manifest.kind {
            PluginKind::Decoder => (self.decoder_default_mib, self.decoder_cap_mib),
            // A stretcher holds what an effect holds: some audio and what
            // it has worked out from it.
            PluginKind::Dsp | PluginKind::Stretcher => (self.dsp_default_mib, self.dsp_cap_mib),
            PluginKind::Visualizer => (self.visualizer_default_mib, self.visualizer_cap_mib),
        };
        manifest.memory_mib.unwrap_or(default).min(cap) as usize * MIB
    }
}

/// Why an instance failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Failure {
    #[error("the plugin could not be instantiated: {0}")]
    Instantiation(String),
    #[error("the plugin crashed: {0}")]
    Trap(String),
    #[error("a call ran past its time limit of {} ms", limit.as_millis())]
    TimeLimit { limit: Duration },
    #[error("the plugin asked for {requested} bytes of memory; its ceiling is {ceiling} bytes")]
    MemoryLimit { requested: usize, ceiling: usize },
    #[error("the plugin asked for more memory while processing audio")]
    MemoryGrowthWhileProcessing { requested: usize },
}

/// Advances the engine's epoch on a timer, which is what makes time limits
/// take effect. One runs for as long as the runtime exists.
struct EpochTicker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl EpochTicker {
    fn start(engine: Engine) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = Arc::clone(&stop);
            thread::Builder::new()
                .name("plugin-epoch".into())
                .spawn(move || {
                    while !stop.load(Relaxed) {
                        thread::sleep(TICK);
                        engine.increment_epoch();
                    }
                })
                .expect("the epoch thread starts")
        };
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for EpochTicker {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What an instance is created with.
pub struct InstanceConfig {
    /// The kind of plugin, which decides what the instance may import.
    pub kind: PluginKind,
    /// The id of the plugin the instance is of. With it, the instance's
    /// diagnostics can be asked for by plugin: see
    /// [`PluginRuntime::diagnostics_of`].
    pub plugin: Option<String>,
    /// Ceiling on the instance's linear memory, in bytes.
    pub memory_ceiling: usize,
    pub assets: Assets,
}

impl InstanceConfig {
    /// The configuration for a validated plugin loaded from `package`.
    pub fn for_plugin(
        plugin: &ValidatedPlugin,
        package: PathBuf,
        policy: &MemoryPolicy,
        limits: &PackageLimits,
    ) -> Self {
        Self {
            kind: plugin.manifest.kind,
            plugin: Some(plugin.manifest.id.clone()),
            memory_ceiling: policy.ceiling(&plugin.manifest),
            assets: Assets::of_package(package, plugin.assets.clone(), limits.asset),
        }
    }
}

/// Creates plugin instances. One exists per engine.
pub struct PluginRuntime {
    engine: Engine,
    /// One linker per plugin kind, each holding exactly the imports of that
    /// kind's world.
    dsp: Linker<HostState>,
    decoder: Linker<HostState>,
    visualizer: Linker<HostState>,
    /// The diagnostics of the latest instance of each plugin, by plugin id.
    /// They outlive the instance, so that a failure can still be read.
    latest: Mutex<HashMap<String, Diagnostics>>,
    _ticker: EpochTicker,
}

impl PluginRuntime {
    pub fn new(engine: Engine) -> wasmtime::Result<Self> {
        Self::with_visualizer_imports(engine, &|_| Ok(()))
    }

    /// A runtime whose visualizers are linked what `add` adds besides the
    /// host interface: the GPU interface, which the Visualization Host
    /// implements. Without it a visualizer that uses the GPU cannot be
    /// instantiated.
    pub fn with_visualizer_imports(
        engine: Engine,
        add: &dyn Fn(&mut Linker<HostState>) -> wasmtime::Result<()>,
    ) -> wasmtime::Result<Self> {
        // Only the interfaces of a kind's world are linked for it. A component
        // that imports anything else, WASI included, cannot be instantiated.
        let with_host = || -> wasmtime::Result<Linker<HostState>> {
            let mut linker = Linker::new(&engine);
            host::add_to_linker::<HostState, HasSelf<HostState>>(&mut linker, |state| state)?;
            Ok(linker)
        };
        let dsp = with_host()?;
        let mut decoder = with_host()?;
        io::add_to_linker::<HostState, HasSelf<HostState>>(&mut decoder, |state| state)?;
        let mut visualizer = with_host()?;
        add(&mut visualizer)?;
        Ok(Self {
            latest: Mutex::default(),
            _ticker: EpochTicker::start(engine.clone()),
            engine,
            dsp,
            decoder,
            visualizer,
        })
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The diagnostics of the latest instance made of a plugin, by its id.
    pub fn diagnostics_of(&self, plugin: &str) -> Option<Diagnostics> {
        self.latest.lock().ok()?.get(plugin).cloned()
    }

    /// Creates an instance of `component` in a sandbox of its own.
    pub fn instantiate(
        &self,
        component: &Component,
        config: InstanceConfig,
    ) -> Result<Sandbox, Failure> {
        let mut store = Store::new(
            &self.engine,
            HostState::new(config.memory_ceiling, config.assets),
        );
        store.limiter(|state| &mut state.memory);
        store.set_epoch_deadline(ticks(INSTANTIATION_LIMIT));
        let linker = match config.kind {
            // The stretcher's world imports what the DSP world imports.
            PluginKind::Dsp | PluginKind::Stretcher => &self.dsp,
            PluginKind::Decoder => &self.decoder,
            PluginKind::Visualizer => &self.visualizer,
        };
        let instance = linker.instantiate(&mut store, component).map_err(|error| {
            match store.data_mut().memory.take_denied() {
                Some(denied) => memory_failure(denied),
                None => Failure::Instantiation(format!("{error:#}")),
            }
        })?;
        let state = store.data();
        state.diagnostics.set_memory_bytes(state.memory.current());
        if let Some(plugin) = config.plugin
            && let Ok(mut latest) = self.latest.lock()
        {
            latest.insert(plugin, state.diagnostics.clone());
        }
        Ok(Sandbox {
            store,
            instance,
            failure: None,
        })
    }
}

/// A time limit as a number of epoch ticks from now. One tick is added
/// because the current tick is already partly over.
fn ticks(limit: Duration) -> u64 {
    (limit.as_micros().div_ceil(TICK.as_micros()) as u64).max(1) + 1
}

fn memory_failure(denied: MemoryDenied) -> Failure {
    match denied {
        MemoryDenied::OverCeiling { requested, ceiling } => {
            Failure::MemoryLimit { requested, ceiling }
        }
        MemoryDenied::WhileFrozen { requested } => {
            Failure::MemoryGrowthWhileProcessing { requested }
        }
    }
}

/// One plugin instance in its sandbox.
pub struct Sandbox {
    store: Store<HostState>,
    instance: Instance,
    failure: Option<Failure>,
}

impl Sandbox {
    /// Calls into the instance. `call` gets the store and makes the call;
    /// `limit` is how long it may take.
    ///
    /// When the call traps, runs over its time or asks for memory it may not
    /// have, the instance fails: this and every later call return the reason.
    pub fn call<R>(
        &mut self,
        phase: Phase,
        limit: Duration,
        call: impl FnOnce(&mut Store<HostState>, &Instance) -> wasmtime::Result<R>,
    ) -> Result<R, Failure> {
        if let Some(failure) = &self.failure {
            return Err(failure.clone());
        }
        self.store.data_mut().phase = phase;
        self.store.set_epoch_deadline(ticks(limit));

        let result = call(&mut self.store, &self.instance);
        let state = self.store.data();
        state.diagnostics.set_memory_bytes(state.memory.current());

        // A refused request for memory is the plugin's failure whether or not
        // the plugin went on to trap because of it.
        let denied = self.store.data_mut().memory.take_denied();
        let failure = match (result, denied) {
            (Ok(value), None) => return Ok(value),
            (_, Some(denied)) => memory_failure(denied),
            (Err(error), None) => match error.downcast_ref::<Trap>() {
                Some(Trap::Interrupt) => Failure::TimeLimit { limit },
                _ => Failure::Trap(format!("{error:#}")),
            },
        };
        self.store.data().diagnostics.set_failure(failure.clone());
        self.failure = Some(failure.clone());
        Err(failure)
    }

    /// The component instance, for looking up its exports.
    pub fn instance(&self) -> &Instance {
        &self.instance
    }

    /// The store, for looking up exports. Calls go through [`Sandbox::call`].
    pub fn store_mut(&mut self) -> &mut Store<HostState> {
        &mut self.store
    }

    /// Why the instance failed, if it has.
    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    /// Bytes of linear memory the instance has.
    pub fn memory_bytes(&self) -> usize {
        self.store.data().memory.current()
    }

    /// While frozen, any request for more memory fails the instance. An
    /// instance in a DSP chain is frozen.
    pub fn set_memory_frozen(&mut self, frozen: bool) {
        self.store.data_mut().memory.set_frozen(frozen);
    }

    /// The instance's diagnostics. The handle can be cloned and read from
    /// another thread while the instance is in use.
    pub fn diagnostics(&self) -> &Diagnostics {
        &self.store.data().diagnostics
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::time::Instant;

    use softaux_test_fixtures::Fixture;
    use softaux_test_fixtures::model::{faulty_dsp, gain, host_calls};
    use tempfile::NamedTempFile;

    use super::*;
    use crate::bindings::dsp_plugin::DspPlugin;
    use crate::bindings::dsp_plugin::exports::softaux::plugin::dsp::StreamConfig;
    use crate::bindings::types::{ParamChange, ParamValue};
    use crate::engine;
    use crate::host_state::{LogBuffer, LogLevel, LogLine};
    use crate::package::{Asset, read_package};

    const LIMIT: Duration = Duration::from_secs(5);
    const CONFIG: StreamConfig = StreamConfig {
        sample_rate: 48_000,
        channels: 1,
        max_block_frames: 512,
        max_output_frames: 512,
    };

    fn runtime() -> PluginRuntime {
        PluginRuntime::new(engine::new().unwrap()).unwrap()
    }

    fn component(runtime: &PluginRuntime, fixture: Fixture) -> Component {
        Component::new(runtime.engine(), fixture.component()).unwrap()
    }

    /// A DSP fixture instance with its bindings, prepared with `params`.
    struct Dsp {
        sandbox: Sandbox,
        plugin: DspPlugin,
    }

    /// The id the instances made here are registered under.
    const PLUGIN: &str = "org.example.under-test";

    impl Dsp {
        fn new(
            runtime: &PluginRuntime,
            fixture: Fixture,
            memory_ceiling: usize,
            assets: Assets,
        ) -> Self {
            let mut sandbox = runtime
                .instantiate(
                    &component(runtime, fixture),
                    InstanceConfig {
                        kind: PluginKind::Dsp,
                        plugin: Some(PLUGIN.into()),
                        memory_ceiling,
                        assets,
                    },
                )
                .unwrap();
            let instance = *sandbox.instance();
            let plugin = DspPlugin::new(sandbox.store_mut(), &instance).unwrap();
            Self { sandbox, plugin }
        }

        fn prepared(runtime: &PluginRuntime, fixture: Fixture, params: &[ParamValue]) -> Self {
            let mut dsp = Self::new(runtime, fixture, 64 * MIB, Assets::none());
            dsp.prepare(params);
            dsp
        }

        fn prepare(&mut self, params: &[ParamValue]) {
            let plugin = &self.plugin;
            self.sandbox
                .call(Phase::Setup, LIMIT, |store, _| {
                    plugin
                        .softaux_plugin_dsp()
                        .call_prepare(store, CONFIG, params)
                })
                .unwrap()
                .unwrap();
        }

        fn process_in(
            &mut self,
            phase: Phase,
            limit: Duration,
            samples: &[f32],
            changes: &[ParamChange],
        ) -> Result<Vec<f32>, Failure> {
            let plugin = &self.plugin;
            self.sandbox.call(phase, limit, |store, _| {
                plugin
                    .softaux_plugin_dsp()
                    .call_process(store, samples, changes)
                    .map(|processed| processed.samples)
            })
        }

        fn process(&mut self, samples: &[f32]) -> Result<Vec<f32>, Failure> {
            self.process_in(Phase::Running, LIMIT, samples, &[])
        }
    }

    fn mode(mode: faulty_dsp::Mode) -> ParamValue {
        ParamValue::Choice(mode.choice())
    }

    fn ramp(frames: usize) -> Vec<f32> {
        (0..frames).map(|frame| frame as f32 / 1024.0).collect()
    }

    /// The host-calls fixture, with its package on disk so assets can be read.
    fn host_calls(runtime: &PluginRuntime, lines: i32, line_length: i32) -> (Dsp, NamedTempFile) {
        let mut package = NamedTempFile::new().unwrap();
        package.write_all(Fixture::HostCalls.package()).unwrap();
        let entries = read_package(package.reopen().unwrap(), &PackageLimits::default())
            .unwrap()
            .assets;
        let assets = Assets::of_package(package.path().to_owned(), entries, MIB as u64);
        let mut dsp = Dsp::new(runtime, Fixture::HostCalls, 64 * MIB, assets);
        dsp.prepare(&[ParamValue::Integer(lines), ParamValue::Integer(line_length)]);
        (dsp, package)
    }

    // nornheim: SOFT-8
    #[test]
    fn instance_returns_what_the_plugin_computes() {
        let runtime = runtime();
        let mut dsp = Dsp::prepared(&runtime, Fixture::Gain, &[ParamValue::Number(0.5)]);

        let output = dsp.process(&ramp(256)).unwrap();

        assert_eq!(output, gain::reference(&ramp(256), 1, 0.5));
    }

    // nornheim: SOFT-8/AC1
    #[test]
    fn instance_prepared_on_one_thread_processes_on_another() {
        let runtime = runtime();
        let mut dsp = Dsp::prepared(&runtime, Fixture::Gain, &[ParamValue::Number(0.5)]);

        let output = thread::spawn(move || dsp.process(&ramp(256)).unwrap())
            .join()
            .unwrap();

        assert_eq!(output, gain::reference(&ramp(256), 1, 0.5));
    }

    // nornheim: SOFT-8/AC7
    #[test]
    fn plugin_growing_past_its_ceiling_fails_naming_the_ceiling() {
        let runtime = runtime();
        let mut dsp = Dsp::new(&runtime, Fixture::FaultyDsp, 4 * MIB, Assets::none());
        dsp.prepare(&[mode(faulty_dsp::Mode::GrowMemory)]);

        let result = dsp.process(&ramp(64));

        assert!(matches!(
            result,
            Err(Failure::MemoryLimit { ceiling, .. }) if ceiling == 4 * MIB
        ));
    }

    // nornheim: SOFT-10/AC9
    #[test]
    fn plugin_growing_while_frozen_fails_as_growth_while_processing() {
        let runtime = runtime();
        let mut dsp = Dsp::prepared(
            &runtime,
            Fixture::FaultyDsp,
            &[mode(faulty_dsp::Mode::GrowMemory)],
        );
        dsp.sandbox.set_memory_frozen(true);

        let result = dsp.process(&ramp(64));

        assert!(matches!(
            result,
            Err(Failure::MemoryGrowthWhileProcessing { .. })
        ));
    }

    // nornheim: SOFT-8/AC8
    #[test]
    fn call_that_does_not_return_fails_with_its_time_limit() {
        let runtime = runtime();
        let mut dsp = Dsp::prepared(
            &runtime,
            Fixture::FaultyDsp,
            &[mode(faulty_dsp::Mode::Hang)],
        );
        let limit = Duration::from_millis(50);

        let result = dsp.process_in(Phase::Running, limit, &ramp(64), &[]);

        assert_eq!(result, Err(Failure::TimeLimit { limit }));
    }

    // nornheim: SOFT-8/AC8
    #[test]
    fn call_that_does_not_return_is_interrupted_between_its_limit_and_its_limit_plus_the_margin() {
        let runtime = runtime();
        let mut dsp = Dsp::prepared(
            &runtime,
            Fixture::FaultyDsp,
            &[mode(faulty_dsp::Mode::Hang)],
        );
        let limit = Duration::from_millis(50);
        // Two ticks of the epoch timer by design; the rest allows for a busy
        // test machine delaying the timer thread.
        let margin = Duration::from_millis(150);

        let start = Instant::now();
        let _ = dsp.process_in(Phase::Running, limit, &ramp(64), &[]);
        let elapsed = start.elapsed();

        assert!(
            (limit..limit + margin).contains(&elapsed),
            "interrupted after {elapsed:?}"
        );
    }

    // nornheim: SOFT-8/AC9
    #[test]
    fn trap_fails_the_call_with_the_trap_as_the_reason() {
        let runtime = runtime();
        let mut dsp = Dsp::prepared(
            &runtime,
            Fixture::FaultyDsp,
            &[mode(faulty_dsp::Mode::Trap)],
        );

        let result = dsp.process(&ramp(64));

        assert!(matches!(result, Err(Failure::Trap(_))));
    }

    // nornheim: SOFT-8/AC9
    #[test]
    fn instance_that_trapped_is_marked_failed_with_the_reason() {
        let runtime = runtime();
        let mut dsp = Dsp::prepared(
            &runtime,
            Fixture::FaultyDsp,
            &[mode(faulty_dsp::Mode::Trap)],
        );

        let failure = dsp.process(&ramp(64)).unwrap_err();

        assert_eq!(dsp.sandbox.failure(), Some(&failure));
    }

    // nornheim: SOFT-8/AC9
    #[test]
    fn call_on_a_failed_instance_returns_the_original_failure() {
        let runtime = runtime();
        let mut dsp = Dsp::prepared(
            &runtime,
            Fixture::FaultyDsp,
            &[mode(faulty_dsp::Mode::Hang)],
        );
        let limit = Duration::from_millis(20);
        let _ = dsp.process_in(Phase::Running, limit, &ramp(64), &[]);

        let later = dsp.process(&ramp(64));

        assert_eq!(later, Err(Failure::TimeLimit { limit }));
    }

    // nornheim: SOFT-8/AC10
    #[test]
    fn another_instance_of_the_same_plugin_returns_its_block_after_one_traps() {
        let runtime = runtime();
        let mut healthy = Dsp::prepared(
            &runtime,
            Fixture::FaultyDsp,
            &[mode(faulty_dsp::Mode::Good)],
        );
        let mut failing = Dsp::prepared(
            &runtime,
            Fixture::FaultyDsp,
            &[mode(faulty_dsp::Mode::Trap)],
        );
        let _ = failing.process(&ramp(64));

        let output = healthy.process(&ramp(64)).unwrap();

        assert_eq!(output, ramp(64));
    }

    // nornheim: SOFT-8/AC10
    #[test]
    fn instance_of_another_plugin_continues_its_output_after_one_traps() {
        let runtime = runtime();
        let mut gain = Dsp::prepared(&runtime, Fixture::Gain, &[ParamValue::Number(1.0)]);
        let first = gain.process(&ramp(256)).unwrap();
        let mut failing = Dsp::prepared(
            &runtime,
            Fixture::FaultyDsp,
            &[mode(faulty_dsp::Mode::Trap)],
        );
        let _ = failing.process(&ramp(64));

        let second = gain.process(&ramp(256)).unwrap();

        let mut both = ramp(256);
        both.extend(ramp(256));
        assert_eq!([first, second].concat(), gain::reference(&both, 1, 1.0));
    }

    // nornheim: SOFT-8
    #[test]
    fn line_logged_at_prepare_is_kept_with_its_level() {
        let runtime = runtime();
        let (dsp, _package) = host_calls(&runtime, 0, 0);

        let lines = dsp.sandbox.diagnostics().log_lines();

        assert_eq!(
            lines,
            [LogLine {
                level: LogLevel::Info,
                message: "asset read at prepare".into(),
            }]
        );
    }

    // nornheim: SOFT-8/AC12
    #[test]
    fn asset_requested_at_prepare_is_read_from_the_plugin_package() {
        let runtime = runtime();
        let (mut dsp, _package) = host_calls(&runtime, 0, 0);

        let output = dsp.process(&[0.0; 8]).unwrap();

        assert_eq!(
            output[host_calls::SAMPLE_ASSET_AT_PREPARE],
            f32::from(host_calls::ASSET_CONTENTS[0])
        );
    }

    // nornheim: SOFT-8/AC12
    #[test]
    fn asset_requested_during_process_is_answered_with_none() {
        let runtime = runtime();
        let (mut dsp, _package) = host_calls(&runtime, 0, 0);

        let output = dsp.process(&[0.5; 8]).unwrap();

        assert_eq!(output[host_calls::SAMPLE_ASSET_IN_PROCESS], 0.0);
    }

    // nornheim: SOFT-8
    #[test]
    fn asset_whose_name_the_package_does_not_list_is_none() {
        let assets = Assets::of_package(
            PathBuf::from("/nonexistent.softaux-plugin"),
            vec![Asset {
                name: "data.bin".into(),
                size: 4,
            }],
            MIB as u64,
        );

        assert_eq!(assets.read("../manifest.toml"), None);
    }

    // nornheim: SOFT-11/AC4
    #[test]
    fn lines_logged_during_real_time_processing_are_counted_as_dropped() {
        let runtime = runtime();
        let (mut dsp, _package) = host_calls(&runtime, 5, 10);

        dsp.process_in(Phase::RealTime, LIMIT, &[0.0; 8], &[])
            .unwrap();

        assert_eq!(dsp.sandbox.diagnostics().snapshot().dropped_log_lines, 5);
    }

    // nornheim: SOFT-8/AC11
    #[test]
    fn line_longer_than_the_limit_is_kept_cut_to_the_limit() {
        let runtime = runtime();
        let (mut dsp, _package) = host_calls(&runtime, 1, 5000);

        dsp.process(&[0.0; 8]).unwrap();

        let lines = dsp.sandbox.diagnostics().log_lines();
        assert_eq!(
            lines.last().unwrap().message.chars().count(),
            LogBuffer::MAX_CHARS
        );
    }

    // nornheim: SOFT-8/AC11, SOFT-11/AC4
    #[test]
    fn lines_over_the_rate_are_counted_as_dropped() {
        let runtime = runtime();
        let (mut dsp, _package) = host_calls(&runtime, 10_000, 4);

        dsp.process(&[0.0; 8]).unwrap();

        // 10 000 lines arrive within the call. At most the burst, plus what
        // the rate allows over the few milliseconds the call takes, are kept.
        let kept = dsp.sandbox.diagnostics().log_lines().len() as u64;
        assert_eq!(
            dsp.sandbox.diagnostics().snapshot().dropped_log_lines,
            10_001 - kept
        );
    }

    // nornheim: SOFT-8/AC13
    #[test]
    fn component_importing_wasi_fails_to_instantiate_naming_the_import() {
        let runtime = runtime();

        let result = runtime.instantiate(
            &component(&runtime, Fixture::ExtraImport),
            InstanceConfig {
                kind: PluginKind::Dsp,
                plugin: None,
                memory_ceiling: 64 * MIB,
                assets: Assets::none(),
            },
        );

        assert!(matches!(
            result,
            Err(Failure::Instantiation(ref message)) if message.contains("wasi:clocks/monotonic-clock")
        ));
    }

    // nornheim: SOFT-11/AC1
    #[test]
    fn memory_reported_for_an_instance_grows_by_at_least_what_the_plugin_allocates() {
        let runtime = runtime();
        let mut dsp = Dsp::prepared(
            &runtime,
            Fixture::FaultyDsp,
            &[mode(faulty_dsp::Mode::GrowMemory)],
        );
        let before = dsp.sandbox.memory_bytes();

        dsp.process(&ramp(64)).unwrap();

        // The fixture allocates 8 MiB in this mode.
        assert!(dsp.sandbox.memory_bytes() - before >= 8 * MIB);
    }

    // nornheim: SOFT-11/AC1, SOFT-11/AC3
    #[test]
    fn failure_of_an_instance_is_readable_through_its_diagnostics_from_another_thread() {
        let runtime = runtime();
        let mut dsp = Dsp::prepared(
            &runtime,
            Fixture::FaultyDsp,
            &[mode(faulty_dsp::Mode::Trap)],
        );
        let diagnostics = dsp.sandbox.diagnostics().clone();

        let failure = thread::spawn(move || dsp.process(&ramp(64)).unwrap_err())
            .join()
            .unwrap();

        assert_eq!(diagnostics.snapshot().failure, Some(failure));
    }

    // nornheim: SOFT-11/AC3
    #[test]
    fn diagnostics_asked_for_by_plugin_id_are_those_of_its_latest_instance() {
        let runtime = runtime();
        let _earlier = Dsp::prepared(&runtime, Fixture::Gain, &[ParamValue::Number(0.5)]);
        let latest = Dsp::prepared(&runtime, Fixture::Gain, &[ParamValue::Number(0.5)]);
        latest.sandbox.diagnostics().count_overrun();

        let found = runtime.diagnostics_of(PLUGIN).unwrap();

        assert_eq!(found.snapshot().overruns, 1);
    }

    // nornheim: SOFT-11/AC1
    #[test]
    fn memory_in_diagnostics_is_the_memory_the_instance_has() {
        let runtime = runtime();
        let mut dsp = Dsp::prepared(
            &runtime,
            Fixture::FaultyDsp,
            &[mode(faulty_dsp::Mode::GrowMemory)],
        );
        dsp.process(&ramp(64)).unwrap();

        assert_eq!(
            dsp.sandbox.diagnostics().snapshot().memory_bytes,
            dsp.sandbox.memory_bytes() as u64
        );
    }

    fn manifest(memory: &str) -> Manifest {
        Manifest::parse(&format!(
            "[plugin]\nid = \"com.example.eq\"\nname = \"EQ\"\nversion = \"1.0.0\"\nkind = \"dsp\"\napi = \"2.0\"\n{memory}"
        ))
        .unwrap()
    }

    // nornheim: SOFT-8
    #[test]
    fn ceiling_for_a_manifest_that_asks_for_none_is_the_default_for_its_kind() {
        assert_eq!(MemoryPolicy::default().ceiling(&manifest("")), 64 * MIB);
    }

    // nornheim: SOFT-8/AC7
    #[test]
    fn ceiling_for_a_manifest_that_asks_below_the_cap_is_what_it_asks() {
        assert_eq!(
            MemoryPolicy::default().ceiling(&manifest("[limits]\nmemory_mib = 16")),
            16 * MIB
        );
    }

    // nornheim: SOFT-8/AC7
    #[test]
    fn ceiling_for_a_manifest_that_asks_above_the_cap_is_the_cap() {
        assert_eq!(
            MemoryPolicy::default().ceiling(&manifest("[limits]\nmemory_mib = 100000")),
            512 * MIB
        );
    }
}
