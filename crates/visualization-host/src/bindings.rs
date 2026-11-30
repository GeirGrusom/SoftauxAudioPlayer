//! Host bindings for the `visualizer-plugin` world, generated from the WIT
//! package `softaux:plugin` in `wit/`.
//!
//! The interfaces every world shares come from the Plugin Host. The
//! resources of the `gpu` interface are the Visualization Host's own
//! objects.

wasmtime::component::bindgen!({
    path: "../../wit",
    world: "visualizer-plugin",
    // A GPU call can trap: when a plugin holds more objects than it may.
    imports: { default: trappable },
    with: {
        "softaux:plugin/host": softaux_plugin_host::bindings::host,
        "softaux:plugin/types": softaux_plugin_host::bindings::types,
        "softaux:plugin/gpu.gpu-device": crate::gpu::objects::Device,
        "softaux:plugin/gpu.gpu-queue": crate::gpu::objects::Queue,
        "softaux:plugin/gpu.gpu-buffer": crate::gpu::objects::Buffer,
        "softaux:plugin/gpu.gpu-texture": crate::gpu::objects::Texture,
        "softaux:plugin/gpu.gpu-texture-view": crate::gpu::objects::TextureView,
        "softaux:plugin/gpu.gpu-sampler": crate::gpu::objects::Sampler,
        "softaux:plugin/gpu.gpu-shader-module": crate::gpu::objects::ShaderModule,
        "softaux:plugin/gpu.gpu-bind-group": crate::gpu::objects::BindGroup,
        "softaux:plugin/gpu.gpu-bind-group-layout": crate::gpu::objects::BindGroupLayout,
        "softaux:plugin/gpu.gpu-pipeline-layout": crate::gpu::objects::PipelineLayout,
        "softaux:plugin/gpu.gpu-render-pipeline": crate::gpu::objects::RenderPipeline,
        "softaux:plugin/gpu.gpu-compute-pipeline": crate::gpu::objects::ComputePipeline,
        "softaux:plugin/gpu.gpu-command-encoder": crate::gpu::objects::CommandEncoder,
        "softaux:plugin/gpu.gpu-command-buffer": crate::gpu::objects::CommandBuffer,
        "softaux:plugin/gpu.gpu-render-pass-encoder": crate::gpu::objects::RenderPass,
        "softaux:plugin/gpu.gpu-compute-pass-encoder": crate::gpu::objects::ComputePass,
        "softaux:plugin/gpu.gpu-supported-features": crate::gpu::objects::SupportedFeatures,
        "softaux:plugin/gpu.gpu-supported-limits": crate::gpu::objects::SupportedLimits,
        "softaux:plugin/gpu.record-gpu-pipeline-constant-value": crate::gpu::objects::PipelineConstants,
    },
});

/// The visualizer contract.
pub use exports::softaux::plugin::visualizer;
/// The `gpu` interface.
pub use softaux::plugin::gpu;
