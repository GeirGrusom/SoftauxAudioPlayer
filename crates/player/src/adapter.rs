//! The Audio Engine and the Plugin Host as Playback Core sees them.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

use softaux_audio_engine::attribution::UnderrunCause;
use softaux_audio_engine::chain::{ChainEvent, ChainUpdate, PreparedSlot, Retired, UpdateEntry};
use softaux_audio_engine::decode::TrackRequest;
use softaux_audio_engine::engine::{Engine, EngineEvent};
use softaux_audio_engine::stretch::StretcherSource;
use softaux_library::TrackRef;
use softaux_library::metadata::{ReplayGain, TrackMetadata};
use softaux_library::tags::TagSource;
use softaux_platform::audio_device::DeviceChoice;
use softaux_playback_core::control::PolledEngine;
use softaux_playback_core::ports::{
    ChainEntry, EnginePort, EngineReport, EngineTrack, PluginPort, PluginReport,
};
use softaux_playback_core::replay_gain;
use softaux_playback_core::state::{
    AudioSettings, ChainLoad, DropoutCause, EntryId, OutputDevice, ParamValue, SlotId,
};
use softaux_plugin_host::catalog::{Origin, load_package};
use softaux_plugin_host::compile::CompileWorkers;
use softaux_plugin_host::decoders::Decoders;
use softaux_plugin_host::dsp::{DspInstance, DspTimeLimits, ParamChange, StreamConfig};
use softaux_plugin_host::manifest::PluginKind;
use softaux_plugin_host::package::PackageLimits;
use softaux_plugin_host::sandbox::{InstanceConfig, MemoryPolicy, PluginRuntime};
use softaux_plugin_host::stretcher::StretcherTimeLimits;

use softaux_visualization_host::supervisor::{Budgets, StopReason};
use softaux_visualization_host::visualizer::VisualizerTimes;
use softaux_visualization_host::{host, scheduler};

use crate::plugins::{self, Installed, PluginPaths, Scan, precompiled_beside};

/// How often the chain's load is reported.
const LOAD_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

/// How long the engine is given to hand back the chain's slots when the
/// player closes.
const STATES_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// The current parameter values of every decoder, by plugin id, where the
/// decode thread reads them.
pub type DecoderValues = Arc<RwLock<HashMap<String, Vec<ParamValue>>>>;

/// What the plugin side of the adapter is made of.
pub struct PluginSetup {
    pub runtime: Arc<PluginRuntime>,
    pub paths: PluginPaths,
    pub workers: Arc<CompileWorkers>,
    /// The decoders the engine opens files with.
    pub decoders: Arc<RwLock<Decoders>>,
    pub decoder_values: DecoderValues,
    /// What the scan at start found, apart from the decoders, which the
    /// engine already has.
    pub installed: HashMap<String, Installed>,
    pub plugins: softaux_playback_core::state::Plugins,
    /// The most frames the render thread passes a plugin at a time.
    pub block_frames: usize,
    /// The Visualization Host, where there is one.
    pub visualization: Option<VisualizationLink>,
    /// Why the engine runs on an output that plays to nobody, when no
    /// audio output could be opened.
    pub no_output: Option<String>,
    /// How the output was set up when the engine was started.
    pub audio: AudioSettings,
    /// Reads the loudness adjustments stored with a track.
    pub tags: Arc<dyn TagSource>,
    /// Whether the plugin directories are still to be looked through: the
    /// adapter then does it in the background and tells Playback Core
    /// when it is done, instead of telling it at once what was found.
    pub scan_pending: bool,
}

/// The control thread's end of the Visualization Host.
pub struct VisualizationLink {
    pub commands: Sender<host::Command>,
    pub events: Receiver<scheduler::Event>,
}

/// The GPU memory a visualizer may use when its manifest does not say, and
/// the most it may ask for.
const GPU_MEMORY_DEFAULT_MIB: u32 = 128;
const GPU_MEMORY_CAP_MIB: u32 = 1024;

/// Why a visualizer was stopped, in words.
fn stop_text(reason: &StopReason) -> String {
    match reason {
        StopReason::Trapped(what) | StopReason::MemoryLimit(what) => what.clone(),
        StopReason::TimeLimit(limit) => {
            format!("it did not answer within {} ms", limit.as_millis())
        }
        StopReason::OverBudget { cpu, gpu } => format!(
            "it stayed over its time budget (last frame: {:.1} ms of processor, {:.1} ms of GPU)",
            cpu.as_secs_f64() * 1000.0,
            gpu.as_secs_f64() * 1000.0
        ),
        StopReason::ValidationErrors(error) => format!(
            "it kept making GPU calls that are not valid ({}: {})",
            error.call, error.message
        ),
    }
}

/// Loads a visualizer's package and makes what the Visualization Host
/// needs to start it. Runs on a thread of its own.
fn visualizer_spec(
    installed: &Installed,
    workers: &CompileWorkers,
    params: Vec<ParamValue>,
) -> Result<scheduler::VisualizerSpec, String> {
    let limits = PackageLimits::default();
    let (plugin, component) =
        load_package(&installed.package, &limits).map_err(|rejection| rejection.to_string())?;
    let precompiled =
        (installed.origin == Origin::Bundled).then(|| precompiled_beside(&installed.package));
    let loaded = workers
        .load(component, precompiled)
        .recv()
        .map_err(|_| "the compile workers have stopped".to_owned())?
        .map_err(|error| error.to_string())?;
    let megabytes = plugin
        .manifest
        .gpu_memory_mib
        .unwrap_or(GPU_MEMORY_DEFAULT_MIB)
        .min(GPU_MEMORY_CAP_MIB);
    Ok(scheduler::VisualizerSpec {
        component: loaded.component,
        config: InstanceConfig::for_plugin(
            &plugin,
            installed.package.clone(),
            &MemoryPolicy::default(),
            &limits,
        ),
        params,
        gpu_memory: u64::from(megabytes) * 1024 * 1024,
        times: VisualizerTimes::default(),
        budgets: Budgets::default(),
    })
}

/// A request to make an instance of a DSP plugin ready.
struct PrepareRequest {
    ticket: u64,
    slot: SlotId,
    /// Which output format the instance is for, counted in formats seen.
    generation: u64,
    installed: Installed,
    stream: StreamConfig,
    params: Vec<ParamValue>,
    state: Option<Vec<u8>>,
}

/// What the workers send back to the control thread.
enum Done {
    Prepared {
        ticket: u64,
        slot: SlotId,
        generation: u64,
        result: Result<Box<PreparedSlot>, String>,
    },
    Scanned(Box<Scan>),
    InstallFailed {
        package: PathBuf,
        reason: String,
    },
    RemoveFailed {
        plugin: String,
        reason: String,
    },
    /// The visualizer chosen could not be loaded.
    VisualizerFailed(String),
    /// The stretcher chosen has been loaded, or could not be.
    Stretcher {
        plugin: String,
        /// Which choice of stretcher this is the answer to.
        choice: u64,
        result: Result<Box<StretcherSource>, String>,
    },
    /// The loudness adjustments stored with a track have been read.
    Gain {
        entry: u64,
        stored: ReplayGain,
    },
}

/// Loads a stretcher's package and makes what the engine needs to make
/// instances of it, with these values of the plugin's own parameters. Runs
/// on a thread of its own.
fn stretcher_source(
    installed: &Installed,
    workers: &CompileWorkers,
    params: Vec<ParamValue>,
) -> Result<StretcherSource, String> {
    let limits = PackageLimits::default();
    let (plugin, component) =
        load_package(&installed.package, &limits).map_err(|rejection| rejection.to_string())?;
    let precompiled =
        (installed.origin == Origin::Bundled).then(|| precompiled_beside(&installed.package));
    let loaded = workers
        .load(component, precompiled)
        .recv()
        .map_err(|_| "the compile workers have stopped".to_owned())?
        .map_err(|error| error.to_string())?;
    let package = installed.package.clone();
    Ok(StretcherSource {
        plugin: plugin.manifest.id.clone(),
        component: loaded.component,
        // Values for another version of the plugin's parameters than the one
        // installed would not fit it.
        params: if params.len() == plugin.manifest.params.len() {
            params
        } else {
            softaux_plugin_host::params::defaults(&plugin.manifest)
        },
        config: Box::new(move || {
            InstanceConfig::for_plugin(&plugin, package.clone(), &MemoryPolicy::default(), &limits)
        }),
        times: StretcherTimeLimits::default(),
    })
}

/// Makes the instance a request asks for. Runs on the prepare worker.
fn prepare(
    request: &PrepareRequest,
    runtime: &PluginRuntime,
    workers: &CompileWorkers,
    block_frames: usize,
) -> Result<Box<PreparedSlot>, String> {
    let limits = PackageLimits::default();
    let installed = &request.installed;
    let (plugin, component) =
        load_package(&installed.package, &limits).map_err(|rejection| rejection.to_string())?;
    let precompiled =
        (installed.origin == Origin::Bundled).then(|| precompiled_beside(&installed.package));
    let loaded = workers
        .load(component, precompiled)
        .recv()
        .map_err(|_| "the compile workers have stopped".to_owned())?
        .map_err(|error| error.to_string())?;
    let config = InstanceConfig::for_plugin(
        &plugin,
        installed.package.clone(),
        &MemoryPolicy::default(),
        &limits,
    );
    let mut instance = DspInstance::prepare(
        runtime,
        &loaded.component,
        config,
        request.stream,
        &request.params,
        DspTimeLimits::default(),
    )
    .map_err(|error| error.to_string())?;
    if let Some(state) = &request.state {
        // State the plugin no longer accepts is not a reason to do without
        // the plugin: it starts from its parameter values.
        let _ = instance.load_state(state);
    }
    Ok(Box::new(PreparedSlot::new(
        request.slot.0,
        instance,
        request.stream.channels as usize,
        block_frames,
    )))
}

/// Passes Playback Core's instructions to the engine and the plugin host,
/// and their events back as reports. A track is identified to the engine by
/// the id of the queue entry it is, a chain slot by its slot id.
pub struct EngineAdapter {
    engine: Engine,
    paths: PluginPaths,
    workers: Arc<CompileWorkers>,
    decoders: Arc<RwLock<Decoders>>,
    decoder_values: DecoderValues,
    installed: HashMap<String, Installed>,
    /// Reports that are ready to be handed over.
    reports: Vec<EngineReport>,
    prepare_requests: Sender<PrepareRequest>,
    done_sender: Sender<Done>,
    done: Receiver<Done>,
    /// Counts the output formats seen, so that an instance made for an
    /// earlier one is recognised.
    generation: u64,
    /// Instances that are ready and not in the chain yet, by slot.
    prepared: HashMap<u64, Box<PreparedSlot>>,
    /// The slots the engine's chain holds, or has been sent.
    in_chain: HashSet<u64>,
    /// The chain as last asked for, kept while the engine has not taken it.
    wanted_chain: Option<Vec<ChainEntry>>,
    /// When the chain's load was last reported.
    load_reported: std::time::Instant,
    visualization: Option<VisualizationLink>,
    audio: AudioSettings,
    tags: Arc<dyn TagSource>,
    /// The loudness adjustments read for the tracks given to the engine,
    /// by entry.
    gains: HashMap<u64, ReplayGain>,
    /// The entry being heard.
    heard: Option<u64>,
    /// Counts the choices of visualizer, so that one that takes long to
    /// compile does not arrive after a later choice.
    visualizer_choice: Arc<AtomicU64>,
    /// Counts the choices of stretcher, so that one loaded for an earlier
    /// choice is not taken up.
    stretcher_choice: u64,
}

impl EngineAdapter {
    pub fn new(engine: Engine, setup: PluginSetup) -> Self {
        let (prepare_requests, requests) = mpsc::channel::<PrepareRequest>();
        let (done_sender, done) = mpsc::channel();
        {
            let done = done_sender.clone();
            let runtime = Arc::clone(&setup.runtime);
            let workers = Arc::clone(&setup.workers);
            let block_frames = setup.block_frames;
            // The worker ends when the adapter, and with it the sender, is
            // dropped.
            let _worker = thread::Builder::new()
                .name("prepare".into())
                .spawn(move || {
                    for request in requests {
                        let result = prepare(&request, &runtime, &workers, block_frames);
                        let sent = done.send(Done::Prepared {
                            ticket: request.ticket,
                            slot: request.slot,
                            generation: request.generation,
                            result,
                        });
                        if sent.is_err() {
                            return;
                        }
                    }
                });
        }
        let scan_pending = setup.scan_pending;
        let mut adapter = Self {
            engine,
            paths: setup.paths,
            workers: setup.workers,
            decoders: setup.decoders,
            decoder_values: setup.decoder_values,
            installed: setup.installed,
            // Playback Core is first told what is installed, when that is
            // known already.
            reports: if setup.scan_pending {
                Vec::new()
            } else {
                vec![EngineReport::Plugin(PluginReport::Scanned(setup.plugins))]
            },
            prepare_requests,
            done_sender,
            done,
            generation: 0,
            prepared: HashMap::new(),
            in_chain: HashSet::new(),
            wanted_chain: None,
            load_reported: std::time::Instant::now(),
            visualization: setup.visualization,
            audio: setup.audio,
            tags: setup.tags,
            gains: HashMap::new(),
            heard: None,
            visualizer_choice: Arc::default(),
            stretcher_choice: 0,
        };
        if let Some(reason) = setup.no_output {
            adapter.reports.push(EngineReport::NoOutput { reason });
        }
        adapter.give_tap();
        // Playback Core is told which output devices there are.
        adapter.list_devices();
        if scan_pending {
            adapter.rescan_after(|| Ok(()));
        }
        adapter
    }

    /// Has the loudness adjustments stored with a track read, off this
    /// thread. They are applied when the track is heard.
    fn read_gain(&self, track: &EngineTrack) {
        let tags = Arc::clone(&self.tags);
        let done = self.done_sender.clone();
        let entry = track.entry.0;
        let track = TrackRef {
            path: track.path.clone(),
            subsong: track.subsong,
        };
        let _reader = thread::Builder::new()
            .name("replay-gain".into())
            .spawn(move || {
                // A track whose tags cannot be read is played as it is.
                let stored = tags
                    .metadata(&track)
                    .map(|raw| TrackMetadata::from_decoder(&raw.tags, &raw.facts).replay_gain)
                    .unwrap_or_default();
                let _ = done.send(Done::Gain { entry, stored });
            });
    }

    /// Sets the gain for the track being heard from its stored adjustments
    /// and the listener's settings.
    fn apply_gain(&mut self) {
        let stored = self
            .heard
            .and_then(|entry| self.gains.get(&entry))
            .copied()
            .unwrap_or_default();
        self.engine
            .set_track_gain(replay_gain::factor(&self.audio, &stored));
    }

    /// Notes which entry is heard now, and sets its gain.
    fn now_heard(&mut self, entry: u64) {
        self.heard = Some(entry);
        self.apply_gain();
    }

    /// Gives the Visualization Host the analysis tap of the device stream
    /// that is open now.
    fn give_tap(&self) {
        if let Some(link) = &self.visualization {
            let audio = self
                .engine
                .tap()
                .map(|tap| Box::new(scheduler::TapAudio(tap)) as Box<dyn scheduler::AudioSource>);
            let _ = link.commands.send(host::Command::Audio(audio));
        }
    }

    /// Passes on what the Visualization Host has reported.
    fn visualization_events(&mut self) {
        let Some(link) = &self.visualization else {
            return;
        };
        let stopped: Vec<String> = link
            .events
            .try_iter()
            .filter_map(|event| match event {
                scheduler::Event::Started => None,
                scheduler::Event::StartFailed(reason) => Some(reason),
                scheduler::Event::Stopped(reason) => Some(stop_text(&reason)),
            })
            .collect();
        for reason in stopped {
            self.report(PluginReport::VisualizerStopped { reason });
        }
    }

    fn report(&mut self, report: PluginReport) {
        self.reports.push(EngineReport::Plugin(report));
    }

    /// Looks through the plugin directories again, on a thread of its own,
    /// after `change` has been made there.
    fn rescan_after(&self, change: impl FnOnce() -> Result<(), Done> + Send + 'static) {
        let paths = self.paths.clone();
        let workers = Arc::clone(&self.workers);
        let done = self.done_sender.clone();
        let _ = thread::Builder::new()
            .name("plugins".into())
            .spawn(move || {
                let outcome = match change() {
                    Ok(()) => Done::Scanned(Box::new(plugins::scan(&paths, &workers))),
                    Err(failed) => failed,
                };
                let _ = done.send(outcome);
            });
    }

    /// Gives the engine the chain that is wanted, if it has not got it yet.
    fn send_chain(&mut self) {
        let Some(chain) = self.wanted_chain.take() else {
            return;
        };
        let mut entries = Vec::with_capacity(chain.len());
        for entry in &chain {
            let id = entry.slot.0;
            let slot = self.prepared.remove(&id);
            // Every slot named has an instance: one made ready, or the one
            // the chain already holds.
            if slot.is_some() || self.in_chain.contains(&id) {
                entries.push(UpdateEntry {
                    id,
                    bypassed: entry.bypassed,
                    slot,
                });
            }
        }
        let ids: HashSet<u64> = entries.iter().map(|entry| entry.id).collect();
        match self.engine.set_chain(Box::new(ChainUpdate { entries })) {
            Ok(()) => self.in_chain = ids,
            // The engine could not take it now. The instances are kept and
            // the chain is sent again later.
            Err(update) => {
                for entry in update.entries {
                    if let Some(slot) = entry.slot {
                        self.prepared.insert(entry.id, slot);
                    }
                }
                self.wanted_chain = Some(chain);
            }
        }
    }

    /// Takes back what the engine's chain has let go of. A slot that left
    /// the chain is asked for the state its plugin wants kept.
    fn collect_retired(&mut self, keep: bool) {
        for retired in self.engine.take_retired() {
            match retired {
                Retired::Slot(slot) if keep => {
                    self.prepared.insert(slot.id, slot);
                }
                Retired::Slot(mut slot) => {
                    if let Ok(state) = slot.instance_mut().save_state() {
                        self.report(PluginReport::SlotState {
                            slot: SlotId(slot.id),
                            state,
                        });
                    }
                }
                Retired::Update(_) => {}
            }
        }
    }

    fn worker_results(&mut self) {
        while let Ok(done) = self.done.try_recv() {
            match done {
                Done::Prepared {
                    ticket,
                    slot,
                    generation,
                    result,
                } => {
                    // An instance for a format that is no longer the
                    // output's is of no use, and nobody waits for it.
                    if generation != self.generation {
                        continue;
                    }
                    let result = result.map(|prepared| {
                        self.prepared.insert(slot.0, prepared);
                    });
                    self.report(PluginReport::Prepared {
                        ticket,
                        slot,
                        result,
                    });
                }
                Done::Scanned(scan) => {
                    let Scan {
                        plugins,
                        installed,
                        decoders,
                    } = *scan;
                    if let Ok(mut current) = self.decoders.write() {
                        *current = decoders;
                    }
                    self.installed = installed;
                    self.report(PluginReport::Scanned(plugins));
                }
                Done::InstallFailed { package, reason } => {
                    self.report(PluginReport::InstallFailed { package, reason });
                }
                Done::RemoveFailed { plugin, reason } => {
                    self.report(PluginReport::RemoveFailed { plugin, reason });
                }
                Done::VisualizerFailed(reason) => {
                    self.report(PluginReport::VisualizerStopped { reason });
                }
                Done::Stretcher {
                    plugin,
                    choice,
                    result,
                } => {
                    // Another stretcher has been chosen in the meantime.
                    if choice != self.stretcher_choice {
                        continue;
                    }
                    match result {
                        Ok(source) => self.engine.set_stretcher(Some(*source)),
                        Err(reason) => self
                            .reports
                            .push(EngineReport::StretcherFailed { plugin, reason }),
                    }
                }
                Done::Gain { entry, stored } => {
                    self.gains.insert(entry, stored);
                    if self.heard == Some(entry) {
                        self.apply_gain();
                    }
                }
            }
        }
    }
}

fn request(track: EngineTrack) -> TrackRequest {
    TrackRequest {
        id: track.entry.0,
        path: track.path,
        subsong: track.subsong,
        start_frame: track.start_frame,
    }
}

impl EnginePort for EngineAdapter {
    fn play(&mut self, track: EngineTrack) {
        // Only the track heard and the one after it are of interest.
        self.gains.clear();
        self.read_gain(&track);
        self.engine.play(request(track));
    }

    fn set_next(&mut self, track: Option<EngineTrack>) {
        if let Some(track) = &track {
            self.read_gain(track);
        }
        self.engine.set_next(track.map(request));
    }

    fn pause(&mut self) {
        self.engine.pause();
    }

    fn resume(&mut self) {
        self.engine.resume();
    }

    fn seek(&mut self, frames: u64) {
        self.engine.seek(frames);
    }

    fn stop(&mut self) {
        self.engine.stop();
    }

    fn set_volume(&mut self, volume: f32) {
        self.engine.set_volume(volume);
    }

    fn set_muted(&mut self, muted: bool) {
        self.engine.set_muted(muted);
    }

    fn set_rate(&mut self, tempo: f32, pitch: f32) {
        self.engine.set_rate(tempo, pitch);
    }

    fn set_stretcher(&mut self, plugin: Option<&str>, params: &[ParamValue]) {
        self.stretcher_choice += 1;
        let installed = plugin
            .and_then(|plugin| self.installed.get(plugin))
            .filter(|installed| installed.plugin.manifest.kind == PluginKind::Stretcher)
            .cloned();
        let Some(installed) = installed else {
            self.engine.set_stretcher(None);
            return;
        };
        // Reading the package and compiling it take time: done on a thread
        // of their own, and given to the engine when ready.
        let choice = self.stretcher_choice;
        let workers = Arc::clone(&self.workers);
        let done = self.done_sender.clone();
        let params = params.to_vec();
        let _loader = thread::Builder::new()
            .name("stretcher".into())
            .spawn(move || {
                let result = stretcher_source(&installed, &workers, params).map(Box::new);
                let _ = done.send(Done::Stretcher {
                    plugin: installed.plugin.manifest.id.clone(),
                    choice,
                    result,
                });
            });
    }

    fn set_audio(&mut self, audio: &AudioSettings) {
        if audio.device != self.audio.device {
            let choice = audio
                .device
                .clone()
                .map_or(DeviceChoice::Default, DeviceChoice::Id);
            self.engine.select_device(choice);
        }
        // The engine leaves a buffer of the length it already has alone.
        self.engine
            .set_rendered_buffer(Duration::from_millis(u64::from(audio.buffer_ms)));
        self.audio = audio.clone();
        self.apply_gain();
    }

    fn list_devices(&mut self) {
        // With no list to be had, none is shown.
        let devices = self
            .engine
            .output_devices()
            .unwrap_or_default()
            .into_iter()
            .map(|device| OutputDevice {
                id: device.id,
                name: device.name,
                is_default: device.is_default,
            })
            .collect();
        self.reports.push(EngineReport::Devices(devices));
    }

    fn sample_rate(&self) -> Option<u32> {
        self.engine.format().map(|format| format.sample_rate)
    }

    fn position(&self) -> Option<(EntryId, u64)> {
        self.engine
            .position()
            .map(|(track, frames)| (EntryId(track), frames))
    }
}

impl PluginPort for EngineAdapter {
    fn prepare(
        &mut self,
        ticket: u64,
        slot: SlotId,
        plugin: &str,
        params: &[ParamValue],
        state: Option<&[u8]>,
    ) {
        let refuse = |adapter: &mut Self, reason: &str| {
            adapter.report(PluginReport::Prepared {
                ticket,
                slot,
                result: Err(reason.to_owned()),
            });
        };
        let Some(installed) = self
            .installed
            .get(plugin)
            .filter(|installed| installed.plugin.manifest.kind == PluginKind::Dsp)
            .cloned()
        else {
            return refuse(self, "the plugin is not installed");
        };
        let Some(format) = self.engine.format() else {
            return refuse(self, "there is no output device");
        };
        let sent = self.prepare_requests.send(PrepareRequest {
            ticket,
            slot,
            generation: self.generation,
            installed,
            stream: StreamConfig {
                sample_rate: format.sample_rate,
                channels: u32::from(format.channels),
                max_block_frames: self.block_frames() as u32,
                max_output_frames: self.block_frames() as u32,
            },
            params: params.to_vec(),
            state: state.map(<[u8]>::to_vec),
        });
        if sent.is_err() {
            refuse(self, "the prepare worker has stopped");
        }
    }

    fn discard(&mut self, slot: SlotId) {
        self.prepared.remove(&slot.0);
    }

    fn set_chain(&mut self, chain: &[ChainEntry]) {
        self.wanted_chain = Some(chain.to_vec());
        self.send_chain();
    }

    fn set_slot_param(&mut self, slot: SlotId, index: u32, value: ParamValue) {
        self.engine.set_param(
            slot.0,
            ParamChange {
                param: index,
                value,
                offset: 0,
            },
        );
    }

    // The Visualization Host takes these over (SOFT-27).
    fn set_visualizer(&mut self, plugin: Option<&str>, params: &[ParamValue]) {
        let Some(link) = &self.visualization else {
            return;
        };
        let choice = self.visualizer_choice.fetch_add(1, Ordering::SeqCst) + 1;
        let installed = plugin
            .and_then(|plugin| self.installed.get(plugin))
            .filter(|installed| installed.plugin.manifest.kind == PluginKind::Visualizer)
            .cloned();
        let Some(installed) = installed else {
            let _ = link.commands.send(host::Command::Select(None));
            return;
        };
        // Reading the package and compiling it take time: done on a thread
        // of their own, and handed to the host when ready.
        let commands = link.commands.clone();
        let latest = Arc::clone(&self.visualizer_choice);
        let workers = Arc::clone(&self.workers);
        let params = params.to_vec();
        let done = self.done_sender.clone();
        let _loader = thread::Builder::new()
            .name("visualizer".into())
            .spawn(move || {
                let spec = visualizer_spec(&installed, &workers, params);
                // A later choice has been made in the meantime.
                if latest.load(Ordering::SeqCst) != choice {
                    return;
                }
                match spec {
                    Ok(spec) => {
                        let _ = commands.send(host::Command::Select(Some(Box::new(spec))));
                    }
                    Err(reason) => {
                        let _ = commands.send(host::Command::Select(None));
                        let _ = done.send(Done::VisualizerFailed(reason));
                    }
                }
            });
    }

    fn set_visualizer_param(&mut self, index: u32, value: ParamValue) {
        if let Some(link) = &self.visualization {
            let _ = link.commands.send(host::Command::SetParam(index, value));
        }
    }

    fn set_decoder_params(&mut self, plugin: &str, params: &[ParamValue]) {
        // Read by the decode thread when it next opens a file.
        if let Ok(mut values) = self.decoder_values.write() {
            values.insert(plugin.to_owned(), params.to_vec());
        }
    }

    fn set_decoder_enabled(&mut self, plugin: &str, enabled: bool) {
        if let Ok(mut decoders) = self.decoders.write() {
            decoders.registry.set_enabled(plugin, enabled);
        }
    }

    fn set_decoder_preference(&mut self, plugins: &[String]) {
        if let Ok(mut decoders) = self.decoders.write() {
            decoders.registry.set_preference(plugins.to_vec());
        }
    }

    fn install(&mut self, package: &Path) {
        let paths = self.paths.clone();
        let package = package.to_owned();
        self.rescan_after(move || {
            plugins::install(&paths, &package)
                .map_err(|reason| Done::InstallFailed { package, reason })
        });
    }

    fn remove(&mut self, plugin: &str) {
        let Some(installed) = self.installed.get(plugin).cloned() else {
            return;
        };
        let plugin = plugin.to_owned();
        self.rescan_after(move || {
            plugins::remove(&installed).map_err(|reason| Done::RemoveFailed { plugin, reason })
        });
    }

    fn carry_on(&mut self) {
        self.engine.carry_on();
    }

    fn take_states(&mut self) -> Vec<(SlotId, Vec<u8>)> {
        // The chain is emptied, and the render thread hands the slots back
        // when it has taken that in. It gets a moment to.
        self.wanted_chain = Some(Vec::new());
        self.send_chain();
        let mut states = Vec::new();
        let deadline = std::time::Instant::now() + STATES_WAIT;
        let mut waiting = self.in_chain.len();
        self.in_chain.clear();
        loop {
            for retired in self.engine.take_retired() {
                if let Retired::Slot(mut slot) = retired {
                    waiting = waiting.saturating_sub(1);
                    if let Ok(state) = slot.instance_mut().save_state() {
                        states.push((SlotId(slot.id), state));
                    }
                }
            }
            if waiting == 0 || std::time::Instant::now() >= deadline {
                return states;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

impl EngineAdapter {
    fn block_frames(&self) -> usize {
        softaux_audio_engine::render::DEFAULT_BLOCK_FRAMES
    }
}

impl PolledEngine for EngineAdapter {
    fn reports(&mut self) -> Vec<EngineReport> {
        for event in self.engine.poll() {
            match event {
                EngineEvent::TrackOpened { track, info, .. } => {
                    self.reports.push(EngineReport::TrackOpened {
                        entry: EntryId(track),
                        frames: info.frames,
                        sample_rate: info.sample_rate,
                        seekable: info.seekable,
                    });
                }
                EngineEvent::TrackStarted { track, position } => {
                    self.now_heard(track);
                    self.reports.push(EngineReport::TrackStarted {
                        entry: EntryId(track),
                        position,
                    });
                }
                EngineEvent::TrackBoundary { from, to } => {
                    self.now_heard(to);
                    self.reports.push(EngineReport::TrackBoundary {
                        from: EntryId(from),
                        to: EntryId(to),
                    });
                }
                EngineEvent::TrackFailed { track, failure, .. } => {
                    self.reports.push(EngineReport::TrackFailed {
                        entry: EntryId(track),
                        reason: failure.to_string(),
                    });
                }
                EngineEvent::EndOfAudio => self.reports.push(EngineReport::EndOfAudio),
                EngineEvent::Chain(ChainEvent::SlotFailed { id, failure }) => {
                    self.report(PluginReport::SlotFault {
                        slot: SlotId(id),
                        reason: failure.to_string(),
                    });
                }
                EngineEvent::Chain(ChainEvent::SlotSwitchedOff { id, reason }) => {
                    self.report(PluginReport::SlotFault {
                        slot: SlotId(id),
                        reason: reason.to_string(),
                    });
                }
                EngineEvent::OutputReopened { format_changed, .. } => {
                    // The new pipeline's chain is empty. With the format
                    // unchanged the instances go back into it as they are.
                    self.wanted_chain = None;
                    self.in_chain.clear();
                    if format_changed {
                        self.generation += 1;
                        self.prepared.clear();
                    }
                    self.collect_retired(!format_changed);
                    // The new device stream has a tap of its own.
                    self.give_tap();
                    self.report(PluginReport::OutputReopened { format_changed });
                }
                EngineEvent::Underrun { cause } => {
                    self.reports.push(EngineReport::Dropout(match cause {
                        UnderrunCause::Plugin { slot, .. } => DropoutCause::Slot(SlotId(slot)),
                        UnderrunCause::Decoder { decoder } => DropoutCause::Decoder(decoder),
                        UnderrunCause::Stretcher { plugin } => DropoutCause::Stretcher(plugin),
                        UnderrunCause::System { .. } => DropoutCause::System,
                    }));
                }
                // Seen in a plugin's details, which read the diagnostics.
                EngineEvent::Chain(ChainEvent::BlockSilenced { .. })
                | EngineEvent::Recovered
                | EngineEvent::Device(_)
                | EngineEvent::DeviceUnavailable { .. } => {}
                EngineEvent::StretcherFailed { plugin, reason } => {
                    self.reports
                        .push(EngineReport::StretcherFailed { plugin, reason });
                }
            }
        }
        if self.load_reported.elapsed() >= LOAD_INTERVAL
            && let Some(status) = self.engine.render_status()
        {
            let load = status.chain_load();
            self.load_reported = std::time::Instant::now();
            self.report(PluginReport::ChainLoad(ChainLoad {
                total: load.total,
                slowest: load.slowest.map(|(slot, share)| (SlotId(slot), share)),
            }));
        }
        self.collect_retired(false);
        self.worker_results();
        self.visualization_events();
        // A chain the engine could not take before is offered again.
        self.send_chain();
        std::mem::take(&mut self.reports)
    }
}
