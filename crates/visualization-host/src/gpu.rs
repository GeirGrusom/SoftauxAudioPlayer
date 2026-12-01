//! The GPU interface a visualizer draws through, implemented on wgpu.
//!
//! A plugin is given a virtual device: the application's real device, seen
//! through the reduced interface, with limits and features that are the same
//! on every machine. Everything a plugin asks for is validated by wgpu
//! before it reaches the driver. A call that is not valid is recorded
//! against the plugin, with the call and the reason, and the object it was
//! to make is invalid: using it later is recorded too and has no effect.

use std::collections::VecDeque;

use softaux_plugin_host::host_state::HostState;
use wasmtime::component::{HasSelf, Linker, Resource};

use crate::bindings::gpu as wit;

mod convert;
mod host;
pub mod objects;

/// How many GPU objects one plugin may hold at a time. A plugin that asks
/// for more is stopped: each object costs the host memory that the plugin's
/// own memory limit does not see.
pub const MAX_OBJECTS: usize = 16_384;

/// How many of the latest errors are kept with their text.
pub const ERRORS_KEPT: usize = 16;

/// The limits of the virtual device: WebGPU's defaults. The application
/// creates its real device with these, so that a plugin that works on one
/// machine works on every machine.
pub fn virtual_limits() -> wgpu::Limits {
    wgpu::Limits::default()
}

/// The features of the virtual device: none beyond the core of WebGPU.
pub const fn virtual_features() -> wgpu::Features {
    wgpu::Features::empty()
}

/// A call that was not valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuError {
    /// The function of the interface that was called.
    pub call: &'static str,
    pub message: String,
}

/// What the host keeps for one visualizer's use of the GPU.
pub struct GpuState {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// How many calls were not valid, since the count was last taken.
    errors: u64,
    recent: VecDeque<GpuError>,
    /// Bytes of GPU memory the plugin's buffers and textures take.
    memory_used: u64,
    memory_budget: u64,
    /// How many GPU objects the plugin holds.
    objects: usize,
}

impl GpuState {
    /// State for a plugin that may use `memory_budget` bytes of GPU memory
    /// on the application's device.
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, memory_budget: u64) -> Self {
        Self {
            device,
            queue,
            errors: 0,
            recent: VecDeque::new(),
            memory_used: 0,
            memory_budget,
            objects: 0,
        }
    }

    /// The number of calls that were not valid since this was last asked.
    pub fn take_error_count(&mut self) -> u64 {
        std::mem::take(&mut self.errors)
    }

    /// The latest calls that were not valid, oldest first.
    pub fn recent_errors(&self) -> impl Iterator<Item = &GpuError> {
        self.recent.iter()
    }

    /// Bytes of GPU memory the plugin's buffers and textures take.
    pub fn memory_used(&self) -> u64 {
        self.memory_used
    }

    /// How many GPU objects the plugin holds.
    pub fn objects(&self) -> usize {
        self.objects
    }

    fn record(&mut self, call: &'static str, message: impl Into<String>) {
        self.errors += 1;
        if self.recent.len() == ERRORS_KEPT {
            self.recent.pop_front();
        }
        self.recent.push_back(GpuError {
            call,
            message: message.into(),
        });
    }

    /// Runs a call to wgpu and catches the validation error it raises, if
    /// any. Error scopes belong to the thread, so what the user interface
    /// does with the same device at the same time is not caught here.
    fn validated<T>(
        &mut self,
        call: &'static str,
        run: impl FnOnce(&wgpu::Device, &wgpu::Queue) -> T,
    ) -> Option<T> {
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = run(&self.device, &self.queue);
        match pollster::block_on(scope.pop()) {
            Some(error) => {
                self.record(call, error.to_string());
                None
            }
            None => Some(result),
        }
    }

    /// Takes `bytes` of the plugin's GPU memory budget, or records why not.
    fn reserve(&mut self, call: &'static str, bytes: u64) -> bool {
        if self.memory_used.saturating_add(bytes) > self.memory_budget {
            self.record(
                call,
                format!(
                    "{bytes} bytes more would pass the plugin's GPU memory budget of {} bytes ({} in use)",
                    self.memory_budget, self.memory_used
                ),
            );
            return false;
        }
        self.memory_used += bytes;
        true
    }

    fn release(&mut self, bytes: u64) {
        self.memory_used = self.memory_used.saturating_sub(bytes);
    }
}

/// Hands the plugin the virtual device, to pass to `init`.
pub(crate) fn give_device(state: &mut HostState) -> wasmtime::Result<Resource<objects::Device>> {
    let (table, gpu) = state.table_and_extension::<GpuState>();
    let gpu = gpu.ok_or_else(|| wasmtime::Error::msg("the plugin was not given a GPU device"))?;
    gpu.objects += 1;
    Ok(table.push(objects::Device)?)
}

/// Puts a view the host made among the plugin's objects for the length of
/// a call.
pub(crate) fn lend_view(
    state: &mut HostState,
    view: wgpu::TextureView,
) -> wasmtime::Result<Resource<objects::TextureView>> {
    let (table, _) = state.table_and_extension::<GpuState>();
    Ok(table.push(objects::TextureView::of(view))?)
}

/// Takes the view back after the call.
pub(crate) fn take_back_view(state: &mut HostState, view: Resource<objects::TextureView>) {
    let (table, _) = state.table_and_extension::<GpuState>();
    let _ = table.delete(view);
}

/// Adds the `gpu` interface to the linker visualizers are instantiated
/// with.
pub fn add_to_linker(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    wit::add_to_linker::<HostState, HasSelf<HostState>>(linker, |state| state)
}
