//! What a plugin holds handles to. An object whose creation was not valid
//! holds nothing, and using it has no effect.

use crate::bindings::gpu as wit;

/// The virtual device. The real one is in [`crate::gpu::GpuState`].
pub struct Device;

pub struct Queue;

pub struct Buffer {
    pub(crate) inner: Option<wgpu::Buffer>,
    pub(crate) size: u64,
    pub(crate) usage: wit::GpuBufferUsage,
    /// What it takes of the plugin's GPU memory budget.
    pub(crate) bytes: u64,
}

pub struct Texture {
    pub(crate) inner: Option<wgpu::Texture>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) depth_or_array_layers: u32,
    pub(crate) mip_level_count: u32,
    pub(crate) sample_count: u32,
    pub(crate) dimension: wit::GpuTextureDimension,
    pub(crate) format: wit::GpuTextureFormat,
    pub(crate) usage: wit::GpuTextureUsage,
    pub(crate) binding_view_dimension: Option<wit::GpuTextureViewDimension>,
    pub(crate) bytes: u64,
}

pub struct TextureView(pub(crate) Option<wgpu::TextureView>);

impl TextureView {
    /// A view the host made: the target a frame is drawn into.
    pub fn of(view: wgpu::TextureView) -> Self {
        Self(Some(view))
    }
}

pub struct Sampler(pub(crate) Option<wgpu::Sampler>);
pub struct ShaderModule(pub(crate) Option<wgpu::ShaderModule>);
pub struct BindGroup(pub(crate) Option<wgpu::BindGroup>);
pub struct BindGroupLayout(pub(crate) Option<wgpu::BindGroupLayout>);
pub struct PipelineLayout(pub(crate) Option<wgpu::PipelineLayout>);
pub struct RenderPipeline(pub(crate) Option<wgpu::RenderPipeline>);
pub struct ComputePipeline(pub(crate) Option<wgpu::ComputePipeline>);

/// Holds the encoder until it is finished.
pub struct CommandEncoder(pub(crate) Option<wgpu::CommandEncoder>);

/// Holds the commands until they are submitted.
pub struct CommandBuffer(pub(crate) Option<wgpu::CommandBuffer>);

/// Holds the pass until it is ended.
pub struct RenderPass(pub(crate) Option<wgpu::RenderPass<'static>>);
pub struct ComputePass(pub(crate) Option<wgpu::ComputePass<'static>>);

pub struct SupportedFeatures;
pub struct SupportedLimits;

/// Values for the overridable constants of a shader, by name.
#[derive(Default)]
pub struct PipelineConstants(pub(crate) Vec<(String, f64)>);
