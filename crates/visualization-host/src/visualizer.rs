//! One visualizer plugin instance, and the calls of its contract.

use std::sync::Arc;
use std::time::Duration;

use softaux_plugin_host::bindings::types::{ParamValue, PluginError, TrackInfo};
use softaux_plugin_host::host_state::Phase;
use softaux_plugin_host::sandbox::{Failure, InstanceConfig, PluginRuntime, Sandbox};
use wasmtime::component::{Component, Resource};

use crate::bindings::VisualizerPlugin;
pub use crate::bindings::visualizer::{AudioFrame, FrameInfo, SurfaceInfo};
use crate::gpu::{self, GpuState};

/// How long each call to a visualizer may take before the plugin is taken
/// to hang.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualizerTimes {
    /// `init` and `resize`, where shaders are compiled.
    pub setup: Duration,
    /// `track-changed` and `set-param`.
    pub control: Duration,
    pub frame: Duration,
}

impl Default for VisualizerTimes {
    fn default() -> Self {
        Self {
            setup: Duration::from_secs(5),
            control: Duration::from_millis(500),
            frame: Duration::from_millis(250),
        }
    }
}

/// Why a visualizer could not be started, or resized.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SetupError {
    #[error(transparent)]
    Failure(#[from] Failure),
    #[error("the plugin reported an error: {0:?}")]
    Plugin(PluginError),
}

/// A running visualizer.
pub struct Visualizer {
    sandbox: Sandbox,
    plugin: VisualizerPlugin,
    times: VisualizerTimes,
    /// Kept for as long as the instance: the runtime's clock is what ends a
    /// call that runs past its time limit.
    _runtime: Arc<PluginRuntime>,
}

impl Visualizer {
    /// Creates an instance of `component`, gives it the virtual device and
    /// calls `init` with the current value of every parameter, in manifest
    /// order.
    pub fn start(
        runtime: &Arc<PluginRuntime>,
        component: &Component,
        config: InstanceConfig,
        gpu: GpuState,
        surface: SurfaceInfo,
        params: &[ParamValue],
        times: VisualizerTimes,
    ) -> Result<Self, SetupError> {
        let instantiation = |error: wasmtime::Error| Failure::Instantiation(format!("{error:#}"));
        let mut sandbox = runtime.instantiate(component, config)?;
        let instance = *sandbox.instance();
        let plugin =
            VisualizerPlugin::new(sandbox.store_mut(), &instance).map_err(instantiation)?;
        sandbox.store_mut().data_mut().set_extension(Box::new(gpu));
        let device = gpu::give_device(sandbox.store_mut().data_mut()).map_err(instantiation)?;

        sandbox
            .call(Phase::Setup, times.setup, |store, _| {
                plugin
                    .softaux_plugin_visualizer()
                    .call_init(store, device, surface, params)
            })?
            .map_err(SetupError::Plugin)?;
        Ok(Self {
            sandbox,
            plugin,
            times,
            _runtime: Arc::clone(runtime),
        })
    }

    /// Tells the plugin the target has another size or format. It may
    /// create shader modules and pipelines again.
    pub fn resize(&mut self, surface: SurfaceInfo) -> Result<(), SetupError> {
        let plugin = &self.plugin;
        self.sandbox
            .call(Phase::Setup, self.times.setup, |store, _| {
                plugin
                    .softaux_plugin_visualizer()
                    .call_resize(store, surface)
            })?
            .map_err(SetupError::Plugin)
    }

    pub fn track_changed(&mut self, track: &TrackInfo) -> Result<(), Failure> {
        let plugin = &self.plugin;
        self.sandbox
            .call(Phase::Running, self.times.control, |store, _| {
                plugin
                    .softaux_plugin_visualizer()
                    .call_track_changed(store, track)
            })
    }

    pub fn set_param(&mut self, param: u32, value: ParamValue) -> Result<(), Failure> {
        let plugin = &self.plugin;
        self.sandbox
            .call(Phase::Running, self.times.control, |store, _| {
                plugin
                    .softaux_plugin_visualizer()
                    .call_set_param(store, param, value)
            })
    }

    /// Has the plugin draw one frame into `target`. The view is the
    /// plugin's for the length of the call only.
    pub fn frame(
        &mut self,
        info: FrameInfo,
        audio: &AudioFrame,
        target: wgpu::TextureView,
    ) -> Result<(), Failure> {
        let plugin = &self.plugin;
        let lent = gpu::lend_view(self.sandbox.store_mut().data_mut(), target)
            .map_err(|error| Failure::Trap(format!("{error:#}")))?;
        let borrowed = Resource::new_borrow(lent.rep());
        let result = self
            .sandbox
            .call(Phase::Running, self.times.frame, |store, _| {
                plugin
                    .softaux_plugin_visualizer()
                    .call_frame(store, info, audio, borrowed)
            });
        gpu::take_back_view(self.sandbox.store_mut().data_mut(), lent);
        result
    }

    /// The instance's diagnostics.
    pub fn diagnostics(&self) -> &softaux_plugin_host::diagnostics::Diagnostics {
        self.sandbox.diagnostics()
    }

    /// What the host keeps for the plugin's use of the GPU.
    pub fn gpu(&mut self) -> &mut GpuState {
        self.sandbox
            .store_mut()
            .data_mut()
            .table_and_extension::<GpuState>()
            .1
            .expect("a visualizer is given its GPU state when it is started")
    }

    pub fn sandbox(&self) -> &Sandbox {
        &self.sandbox
    }
}
