//! A GPU device and the visualizer fixture, for tests that draw.
#![allow(dead_code, reason = "each test file uses its own part of this")]

use softaux_plugin_host::bindings::types::ParamValue;
use softaux_plugin_host::engine;
use softaux_plugin_host::host_state::Assets;
use softaux_plugin_host::manifest::PluginKind;
use softaux_plugin_host::sandbox::{InstanceConfig, PluginRuntime};
use softaux_test_fixtures::Fixture;
use softaux_test_fixtures::model::visualizer::Mode;
use softaux_visualization_host::bindings::gpu::GpuTextureFormat;
use softaux_visualization_host::gpu::{self, GpuState, virtual_features, virtual_limits};
use softaux_visualization_host::visualizer::{
    AudioFrame, FrameInfo, SetupError, SurfaceInfo, Visualizer, VisualizerTimes,
};
use wasmtime::component::Component;

pub const SIDE: u32 = 64;
pub const MIB: u64 = 1024 * 1024;

/// A device made the way the application makes its device: with the limits
/// and features of the virtual device.
pub fn device() -> (wgpu::Device, wgpu::Queue) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("a GPU, or a software one such as lavapipe, is there to test with");
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("test device"),
        required_features: virtual_features(),
        required_limits: virtual_limits(),
        ..Default::default()
    }))
    .expect("the adapter gives a device with WebGPU's default limits")
}

pub fn surface() -> SurfaceInfo {
    SurfaceInfo {
        width: SIDE,
        height: SIDE,
        scale: 1.0,
        format: GpuTextureFormat::Rgba8unorm,
    }
}

pub fn info() -> FrameInfo {
    FrameInfo {
        time: 0.0,
        delta: 1.0 / 60.0,
        playing: true,
        position_seconds: 0.0,
    }
}

/// An audio frame whose first channel has this peak and RMS level, and
/// whose first band has this level.
pub fn audio(peak: f32, rms: f32, band: f32) -> AudioFrame {
    AudioFrame {
        sample_rate: 48_000,
        channels: 1,
        waveform: vec![0.0; 16],
        spectrum: vec![0.0; 8],
        bands: vec![band, 0.0],
        peak: vec![peak],
        rms: vec![rms],
    }
}

/// A device, the fixture running on it, and a target to draw into.
pub struct Rig {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub visualizer: Visualizer,
    pub target: wgpu::Texture,
}

pub fn params(mode: Mode) -> [ParamValue; 2] {
    [ParamValue::Number(1.0), ParamValue::Choice(mode.choice())]
}

/// Starts the fixture in `mode`, with a GPU memory budget and call time
/// limits.
pub fn start(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mode: Mode,
    budget: u64,
    times: VisualizerTimes,
) -> Result<Visualizer, SetupError> {
    let runtime = std::sync::Arc::new(
        PluginRuntime::with_visualizer_imports(engine::new().unwrap(), &gpu::add_to_linker)
            .unwrap(),
    );
    let component = Component::new(runtime.engine(), Fixture::Visualizer.component()).unwrap();
    Visualizer::start(
        &runtime,
        &component,
        InstanceConfig {
            kind: PluginKind::Visualizer,
            plugin: None,
            memory_ceiling: 64 * MIB as usize,
            assets: Assets::none(),
        },
        GpuState::new(device.clone(), queue.clone(), budget),
        surface(),
        &params(mode),
        times,
    )
}

pub fn target(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test target"),
        size: wgpu::Extent3d {
            width: SIDE,
            height: SIDE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// Time limits no call of a well-behaved plugin comes near, however busy
/// the machine is with other tests. The limits go by the clock on the wall.
pub fn patient() -> VisualizerTimes {
    VisualizerTimes {
        setup: std::time::Duration::from_secs(120),
        control: std::time::Duration::from_secs(120),
        frame: std::time::Duration::from_secs(120),
    }
}

pub fn rig(mode: Mode) -> Rig {
    let (device, queue) = device();
    let visualizer = start(&device, &queue, mode, 64 * MIB, patient()).unwrap();
    let target = target(&device);
    Rig {
        device,
        queue,
        visualizer,
        target,
    }
}

impl Rig {
    /// Has the fixture draw a frame for this audio into the target.
    pub fn frame(
        &mut self,
        audio: &AudioFrame,
    ) -> Result<(), softaux_plugin_host::sandbox::Failure> {
        let view = self
            .target
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.visualizer.frame(info(), audio, view)
    }

    /// How far the pixel in the middle of the target is from `expected`, in
    /// the channel where it is furthest. A GPU may round a colour either
    /// way, so a pixel that is right is within one.
    pub fn pixel_error(&self, expected: [u8; 4]) -> u8 {
        let pixel = self.pixel();
        (0..4)
            .map(|channel| pixel[channel].abs_diff(expected[channel]))
            .max()
            .unwrap_or(0)
    }

    /// The pixel in the middle of the target.
    pub fn pixel(&self) -> [u8; 4] {
        read_pixel(&self.device, &self.queue, &self.target, SIDE / 2, SIDE / 2)
    }

    /// The calls that were not valid, as the functions that were called.
    pub fn invalid_calls(&mut self) -> Vec<&'static str> {
        self.visualizer
            .gpu()
            .recent_errors()
            .map(|error| error.call)
            .collect()
    }
}

/// Reads one pixel of a texture back from the GPU.
pub fn read_pixel(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    x: u32,
    y: u32,
) -> [u8; 4] {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        // One row of one pixel; rows are padded to 256 bytes.
        size: 256,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d { x, y, z: 0 },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(1),
            },
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let slice = buffer.slice(..4);
    slice.map_async(wgpu::MapMode::Read, |result| {
        result.expect("the buffer maps")
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("the device finishes the copy");
    let pixel: [u8; 4] = slice.get_mapped_range().expect("the range is mapped")[..4]
        .try_into()
        .unwrap();
    pixel
}

pub fn runtime() -> std::sync::Arc<PluginRuntime> {
    std::sync::Arc::new(
        PluginRuntime::with_visualizer_imports(engine::new().unwrap(), &gpu::add_to_linker)
            .unwrap(),
    )
}

/// The fixture as a visualizer to run, in `mode`, with this brightness.
pub fn spec(
    runtime: &PluginRuntime,
    mode: Mode,
    brightness: f32,
) -> softaux_visualization_host::scheduler::VisualizerSpec {
    softaux_visualization_host::scheduler::VisualizerSpec {
        component: Component::new(runtime.engine(), Fixture::Visualizer.component()).unwrap(),
        config: InstanceConfig {
            kind: PluginKind::Visualizer,
            plugin: None,
            memory_ceiling: 64 * MIB as usize,
            assets: Assets::none(),
        },
        params: vec![
            ParamValue::Number(brightness),
            ParamValue::Choice(mode.choice()),
        ],
        gpu_memory: 64 * MIB,
        times: patient(),
        budgets: softaux_visualization_host::supervisor::Budgets {
            cpu_per_frame: std::time::Duration::from_secs(60),
            gpu_per_frame: std::time::Duration::from_secs(60),
            ..Default::default()
        },
    }
}
