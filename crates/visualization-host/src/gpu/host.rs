//! The functions of the `gpu` interface.

use std::num::NonZeroU64;

use softaux_plugin_host::host_state::{HostState, Phase};
use wasmtime::component::{Resource, ResourceTable};

use super::convert;
use super::objects::{
    BindGroup, BindGroupLayout, Buffer, CommandBuffer, CommandEncoder, ComputePass,
    ComputePipeline, Device, PipelineConstants, PipelineLayout, Queue, RenderPass, RenderPipeline,
    Sampler, ShaderModule, SupportedFeatures, SupportedLimits, Texture, TextureView,
};
use super::{GpuState, MAX_OBJECTS, virtual_limits};
use crate::bindings::gpu as wit;

/// What a host function works with: the plugin's objects and its GPU state.
struct Ctx<'a> {
    table: &'a mut ResourceTable,
    gpu: &'a mut GpuState,
    /// Whether the plugin is in `init` or `resize`.
    setup: bool,
}

fn ctx(state: &mut HostState) -> wasmtime::Result<Ctx<'_>> {
    let setup = state.phase() == Phase::Setup;
    let (table, gpu) = state.table_and_extension::<GpuState>();
    let gpu = gpu.ok_or_else(|| wasmtime::Error::msg("the plugin was not given a GPU device"))?;
    Ok(Ctx { table, gpu, setup })
}

impl Ctx<'_> {
    /// Hands the plugin a new object. A plugin that already holds as many
    /// as it may is stopped.
    fn push<T: Send + 'static>(&mut self, object: T) -> wasmtime::Result<Resource<T>> {
        if self.gpu.objects >= MAX_OBJECTS {
            return Err(wasmtime::Error::msg(format!(
                "the plugin holds {MAX_OBJECTS} GPU objects and asked for another"
            )));
        }
        self.gpu.objects += 1;
        Ok(self.table.push(object)?)
    }

    /// Takes back an object the plugin has let go of.
    fn delete<T: Send + 'static>(&mut self, object: Resource<T>) -> wasmtime::Result<T> {
        self.gpu.objects = self.gpu.objects.saturating_sub(1);
        Ok(self.table.delete(object)?)
    }

    /// Records the use of an object that is not valid, and gives nothing.
    fn valid<T: Clone>(&mut self, call: &'static str, what: &str, inner: &Option<T>) -> Option<T> {
        if inner.is_none() {
            self.gpu.record(call, format!("the {what} is not valid"));
        }
        inner.clone()
    }

    fn buffer(
        &mut self,
        call: &'static str,
        buffer: &Resource<Buffer>,
    ) -> wasmtime::Result<Option<wgpu::Buffer>> {
        let inner = self.table.get(buffer)?.inner.clone();
        Ok(self.valid(call, "buffer", &inner))
    }

    fn texture(
        &mut self,
        call: &'static str,
        texture: &Resource<Texture>,
    ) -> wasmtime::Result<Option<wgpu::Texture>> {
        let inner = self.table.get(texture)?.inner.clone();
        Ok(self.valid(call, "texture", &inner))
    }

    fn view(
        &mut self,
        call: &'static str,
        view: &Resource<TextureView>,
    ) -> wasmtime::Result<Option<wgpu::TextureView>> {
        let inner = self.table.get(view)?.0.clone();
        Ok(self.valid(call, "texture view", &inner))
    }

    fn module(
        &mut self,
        call: &'static str,
        module: &Resource<ShaderModule>,
    ) -> wasmtime::Result<Option<wgpu::ShaderModule>> {
        let inner = self.table.get(module)?.0.clone();
        Ok(self.valid(call, "shader module", &inner))
    }

    /// The values a pipeline stage gives the shader's constants. The plugin
    /// hands the list over with the descriptor.
    fn constants(
        &mut self,
        constants: Option<Resource<PipelineConstants>>,
    ) -> wasmtime::Result<Vec<(String, f64)>> {
        match constants {
            Some(constants) => Ok(self.delete(constants)?.0),
            None => Ok(Vec::new()),
        }
    }

    /// The layout a pipeline is to have: a given one, or none for one
    /// worked out from the shaders. `Err` when the given one is not valid.
    fn layout(
        &mut self,
        call: &'static str,
        layout: &wit::GpuLayoutMode,
    ) -> wasmtime::Result<Result<Option<wgpu::PipelineLayout>, ()>> {
        match layout {
            wit::GpuLayoutMode::Auto => Ok(Ok(None)),
            wit::GpuLayoutMode::Specific(layout) => {
                let inner = self.table.get(layout)?.0.clone();
                Ok(self
                    .valid(call, "pipeline layout", &inner)
                    .map(Some)
                    .ok_or(()))
            }
        }
    }

    /// Shader modules and pipelines are made while the plugin sets up, so
    /// that compiling them never happens in the middle of drawing.
    fn in_setup(&mut self, call: &'static str) -> bool {
        if !self.setup {
            self.gpu.record(
                call,
                "shader modules and pipelines can be created only during init and resize",
            );
        }
        self.setup
    }

    fn copy_texture(
        &mut self,
        call: &'static str,
        info: &wit::GpuTexelCopyTextureInfo,
    ) -> wasmtime::Result<Option<wgpu::TexelCopyTextureInfoBase<wgpu::Texture>>> {
        Ok(self
            .texture(call, &info.texture)?
            .map(|texture| wgpu::TexelCopyTextureInfoBase {
                texture,
                mip_level: info.mip_level.unwrap_or(0),
                origin: convert::origin(info.origin),
                aspect: convert::aspect(info.aspect),
            }))
    }

    fn copy_buffer(
        &mut self,
        call: &'static str,
        info: &wit::GpuTexelCopyBufferInfo,
    ) -> wasmtime::Result<Option<wgpu::TexelCopyBufferInfoBase<wgpu::Buffer>>> {
        Ok(self
            .buffer(call, &info.buffer)?
            .map(|buffer| wgpu::TexelCopyBufferInfoBase {
                buffer,
                layout: convert::texel_layout(info.offset, info.bytes_per_row, info.rows_per_image),
            }))
    }
}

fn as_ref(info: &wgpu::TexelCopyTextureInfoBase<wgpu::Texture>) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo {
        texture: &info.texture,
        mip_level: info.mip_level,
        origin: info.origin,
        aspect: info.aspect,
    }
}

fn buffer_ref(info: &wgpu::TexelCopyBufferInfoBase<wgpu::Buffer>) -> wgpu::TexelCopyBufferInfo<'_> {
    wgpu::TexelCopyBufferInfo {
        buffer: &info.buffer,
        layout: info.layout,
    }
}

/// The part of a buffer from `offset`, `size` bytes long or to its end.
fn slice(buffer: &wgpu::Buffer, offset: Option<u64>, size: Option<u64>) -> wgpu::BufferSlice<'_> {
    let offset = offset.unwrap_or(0);
    match size {
        Some(size) => buffer.slice(offset..offset.saturating_add(size)),
        None => buffer.slice(offset..),
    }
}

/// The offsets given with a bind group: all of them, or the part named.
fn dynamic_offsets(
    data: Option<Vec<u32>>,
    start: Option<u64>,
    length: Option<u32>,
) -> Result<Vec<u32>, wit::SetBindGroupError> {
    let data = data.unwrap_or_default();
    let start = usize::try_from(start.unwrap_or(0)).unwrap_or(usize::MAX);
    let length = length.map_or(data.len().saturating_sub(start), |length| length as usize);
    data.get(start..start.saturating_add(length))
        .map(<[u32]>::to_vec)
        .ok_or_else(|| wit::SetBindGroupError {
            kind: wit::SetBindGroupErrorKind::RangeError,
            message: format!(
                "offsets {start} to {} were asked for of {}",
                start.saturating_add(length),
                data.len()
            ),
        })
}

impl wit::Host for HostState {}

impl wit::HostGpuDevice for HostState {
    fn features(
        &mut self,
        _device: Resource<Device>,
    ) -> wasmtime::Result<Resource<SupportedFeatures>> {
        ctx(self)?.push(SupportedFeatures)
    }

    fn limits(&mut self, _device: Resource<Device>) -> wasmtime::Result<Resource<SupportedLimits>> {
        ctx(self)?.push(SupportedLimits)
    }

    fn queue(&mut self, _device: Resource<Device>) -> wasmtime::Result<Resource<Queue>> {
        ctx(self)?.push(Queue)
    }

    fn create_buffer(
        &mut self,
        _device: Resource<Device>,
        descriptor: wit::GpuBufferDescriptor,
    ) -> wasmtime::Result<Resource<Buffer>> {
        const CALL: &str = "gpu-device.create-buffer";
        let mut ctx = ctx(self)?;
        let bytes = descriptor.size;
        let inner = if ctx.gpu.reserve(CALL, bytes) {
            let made = ctx.gpu.validated(CALL, |device, _| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: descriptor.label.as_deref(),
                    size: descriptor.size,
                    usage: convert::buffer_usage(descriptor.usage),
                    mapped_at_creation: false,
                })
            });
            if made.is_none() {
                ctx.gpu.release(bytes);
            }
            made
        } else {
            None
        };
        ctx.push(Buffer {
            bytes: if inner.is_some() { bytes } else { 0 },
            inner,
            size: descriptor.size,
            usage: descriptor.usage,
        })
    }

    fn create_texture(
        &mut self,
        _device: Resource<Device>,
        descriptor: wit::GpuTextureDescriptor,
    ) -> wasmtime::Result<Resource<Texture>> {
        const CALL: &str = "gpu-device.create-texture";
        let mut ctx = ctx(self)?;
        let view_formats: Vec<wgpu::TextureFormat> = descriptor
            .view_formats
            .iter()
            .flatten()
            .copied()
            .map(convert::texture_format)
            .collect();
        let wanted = wgpu::TextureDescriptor {
            label: descriptor.label.as_deref(),
            size: convert::extent(descriptor.size),
            mip_level_count: descriptor.mip_level_count.unwrap_or(1),
            sample_count: descriptor.sample_count.unwrap_or(1),
            dimension: convert::texture_dimension(descriptor.dimension),
            format: convert::texture_format(descriptor.format),
            usage: convert::texture_usage(descriptor.usage),
            view_formats: &view_formats,
        };
        let bytes = convert::texture_bytes(&wanted);
        let inner = if ctx.gpu.reserve(CALL, bytes) {
            let made = ctx
                .gpu
                .validated(CALL, |device, _| device.create_texture(&wanted));
            if made.is_none() {
                ctx.gpu.release(bytes);
            }
            made
        } else {
            None
        };
        ctx.push(Texture {
            bytes: if inner.is_some() { bytes } else { 0 },
            inner,
            width: wanted.size.width,
            height: wanted.size.height,
            depth_or_array_layers: wanted.size.depth_or_array_layers,
            mip_level_count: wanted.mip_level_count,
            sample_count: wanted.sample_count,
            dimension: descriptor.dimension.unwrap_or(wit::GpuTextureDimension::D2),
            format: descriptor.format,
            usage: descriptor.usage,
            binding_view_dimension: descriptor.texture_binding_view_dimension,
        })
    }

    fn create_sampler(
        &mut self,
        _device: Resource<Device>,
        descriptor: Option<wit::GpuSamplerDescriptor>,
    ) -> wasmtime::Result<Resource<Sampler>> {
        let mut ctx = ctx(self)?;
        let inner = ctx.gpu.validated("gpu-device.create-sampler", |device, _| {
            device.create_sampler(&convert::sampler(descriptor.as_ref()))
        });
        ctx.push(Sampler(inner))
    }

    fn create_bind_group_layout(
        &mut self,
        _device: Resource<Device>,
        descriptor: wit::GpuBindGroupLayoutDescriptor,
    ) -> wasmtime::Result<Resource<BindGroupLayout>> {
        const CALL: &str = "gpu-device.create-bind-group-layout";
        let mut ctx = ctx(self)?;
        let entries: Option<Vec<wgpu::BindGroupLayoutEntry>> = descriptor
            .entries
            .iter()
            .map(|entry| {
                Some(wgpu::BindGroupLayoutEntry {
                    binding: entry.binding,
                    visibility: convert::shader_stages(entry.visibility),
                    ty: convert::binding_type(entry)?,
                    count: None,
                })
            })
            .collect();
        let inner = match entries {
            Some(entries) => ctx.gpu.validated(CALL, |device, _| {
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: descriptor.label.as_deref(),
                    entries: &entries,
                })
            }),
            None => {
                ctx.gpu.record(
                    CALL,
                    "an entry must name exactly one of buffer, sampler, texture and storage-texture",
                );
                None
            }
        };
        ctx.push(BindGroupLayout(inner))
    }

    fn create_pipeline_layout(
        &mut self,
        _device: Resource<Device>,
        descriptor: wit::GpuPipelineLayoutDescriptor,
    ) -> wasmtime::Result<Resource<PipelineLayout>> {
        const CALL: &str = "gpu-device.create-pipeline-layout";
        let mut ctx = ctx(self)?;
        let mut layouts = Vec::with_capacity(descriptor.bind_group_layouts.len());
        let mut usable = true;
        for layout in &descriptor.bind_group_layouts {
            match layout {
                Some(layout) => {
                    let inner = ctx.table.get(layout)?.0.clone();
                    usable &= ctx.valid(CALL, "bind group layout", &inner).is_some();
                    layouts.push(inner);
                }
                None => layouts.push(None),
            }
        }
        let inner = if usable {
            let layouts: Vec<Option<&wgpu::BindGroupLayout>> =
                layouts.iter().map(Option::as_ref).collect();
            ctx.gpu.validated(CALL, |device, _| {
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: descriptor.label.as_deref(),
                    bind_group_layouts: &layouts,
                    immediate_size: 0,
                })
            })
        } else {
            None
        };
        ctx.push(PipelineLayout(inner))
    }

    fn create_bind_group(
        &mut self,
        _device: Resource<Device>,
        descriptor: wit::GpuBindGroupDescriptor,
    ) -> wasmtime::Result<Resource<BindGroup>> {
        const CALL: &str = "gpu-device.create-bind-group";
        /// What an entry binds, held so that it can be borrowed.
        enum Bound {
            Buffer(wgpu::Buffer, u64, Option<NonZeroU64>),
            Sampler(wgpu::Sampler),
            View(wgpu::TextureView),
        }
        let mut ctx = ctx(self)?;
        let layout = {
            let inner = ctx.table.get(&descriptor.layout)?.0.clone();
            ctx.valid(CALL, "bind group layout", &inner)
        };
        let mut bound = Vec::with_capacity(descriptor.entries.len());
        let mut usable = layout.is_some();
        for entry in &descriptor.entries {
            let resource = match &entry.resource {
                wit::GpuBindingResource::GpuBuffer(buffer) => ctx
                    .buffer(CALL, buffer)?
                    .map(|buffer| Bound::Buffer(buffer, 0, None)),
                wit::GpuBindingResource::GpuBufferBinding(binding) => {
                    ctx.buffer(CALL, &binding.buffer)?.map(|buffer| {
                        Bound::Buffer(
                            buffer,
                            binding.offset.unwrap_or(0),
                            binding.size.and_then(NonZeroU64::new),
                        )
                    })
                }
                wit::GpuBindingResource::GpuSampler(sampler) => {
                    let inner = ctx.table.get(sampler)?.0.clone();
                    ctx.valid(CALL, "sampler", &inner).map(Bound::Sampler)
                }
                // A texture is bound through a view of all of it.
                wit::GpuBindingResource::GpuTexture(texture) => {
                    ctx.texture(CALL, texture)?.and_then(|texture| {
                        ctx.gpu
                            .validated(CALL, |_, _| {
                                texture.create_view(&wgpu::TextureViewDescriptor::default())
                            })
                            .map(Bound::View)
                    })
                }
                wit::GpuBindingResource::GpuTextureView(view) => {
                    ctx.view(CALL, view)?.map(Bound::View)
                }
            };
            match resource {
                Some(resource) => bound.push((entry.binding, resource)),
                None => usable = false,
            }
        }
        let inner = match (layout, usable) {
            (Some(layout), true) => {
                let entries: Vec<wgpu::BindGroupEntry<'_>> = bound
                    .iter()
                    .map(|(binding, resource)| wgpu::BindGroupEntry {
                        binding: *binding,
                        resource: match resource {
                            Bound::Buffer(buffer, offset, size) => {
                                wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer,
                                    offset: *offset,
                                    size: *size,
                                })
                            }
                            Bound::Sampler(sampler) => wgpu::BindingResource::Sampler(sampler),
                            Bound::View(view) => wgpu::BindingResource::TextureView(view),
                        },
                    })
                    .collect();
                ctx.gpu.validated(CALL, |device, _| {
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: descriptor.label.as_deref(),
                        layout: &layout,
                        entries: &entries,
                    })
                })
            }
            _ => None,
        };
        ctx.push(BindGroup(inner))
    }

    fn create_shader_module(
        &mut self,
        _device: Resource<Device>,
        descriptor: wit::GpuShaderModuleDescriptor,
    ) -> wasmtime::Result<Resource<ShaderModule>> {
        const CALL: &str = "gpu-device.create-shader-module";
        let mut ctx = ctx(self)?;
        let inner = if ctx.in_setup(CALL) {
            ctx.gpu.validated(CALL, |device, _| {
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: descriptor.label.as_deref(),
                    source: wgpu::ShaderSource::Wgsl(descriptor.code.as_str().into()),
                })
            })
        } else {
            None
        };
        ctx.push(ShaderModule(inner))
    }

    fn create_compute_pipeline(
        &mut self,
        _device: Resource<Device>,
        descriptor: wit::GpuComputePipelineDescriptor,
    ) -> wasmtime::Result<Resource<ComputePipeline>> {
        const CALL: &str = "gpu-device.create-compute-pipeline";
        let mut ctx = ctx(self)?;
        let module = ctx.module(CALL, &descriptor.compute.module)?;
        let constants = ctx.constants(descriptor.compute.constants)?;
        let layout = ctx.layout(CALL, &descriptor.layout)?;
        let inner = match (ctx.in_setup(CALL), module, layout) {
            (true, Some(module), Ok(layout)) => {
                let constants: Vec<(&str, f64)> = constants
                    .iter()
                    .map(|(name, value)| (name.as_str(), *value))
                    .collect();
                ctx.gpu.validated(CALL, |device, _| {
                    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: descriptor.label.as_deref(),
                        layout: layout.as_ref(),
                        module: &module,
                        entry_point: descriptor.compute.entry_point.as_deref(),
                        compilation_options: wgpu::PipelineCompilationOptions {
                            constants: &constants,
                            zero_initialize_workgroup_memory: true,
                        },
                        cache: None,
                    })
                })
            }
            _ => None,
        };
        ctx.push(ComputePipeline(inner))
    }

    fn create_render_pipeline(
        &mut self,
        _device: Resource<Device>,
        descriptor: wit::GpuRenderPipelineDescriptor,
    ) -> wasmtime::Result<Resource<RenderPipeline>> {
        const CALL: &str = "gpu-device.create-render-pipeline";
        let mut ctx = ctx(self)?;
        let in_setup = ctx.in_setup(CALL);
        let vertex_module = ctx.module(CALL, &descriptor.vertex.module)?;
        let vertex_constants = ctx.constants(descriptor.vertex.constants)?;
        let layout = ctx.layout(CALL, &descriptor.layout)?;
        // The fragment stage: its module, constants, entry point and targets.
        let fragment = match descriptor.fragment {
            Some(fragment) => {
                let module = ctx.module(CALL, &fragment.module)?;
                let constants = ctx.constants(fragment.constants)?;
                let targets: Vec<Option<wgpu::ColorTargetState>> = fragment
                    .targets
                    .iter()
                    .map(|target| target.as_ref().map(convert::color_target))
                    .collect();
                Some((module, constants, fragment.entry_point, targets))
            }
            None => None,
        };
        let fragment_usable = fragment
            .as_ref()
            .is_none_or(|(module, ..)| module.is_some());

        let attributes: Vec<Vec<wgpu::VertexAttribute>> = descriptor
            .vertex
            .buffers
            .iter()
            .flatten()
            .map(|buffer| {
                buffer
                    .iter()
                    .flat_map(|buffer| &buffer.attributes)
                    .map(|attribute| wgpu::VertexAttribute {
                        format: convert::vertex_format(attribute.format),
                        offset: attribute.offset,
                        shader_location: attribute.shader_location,
                    })
                    .collect()
            })
            .collect();
        let buffers: Vec<Option<wgpu::VertexBufferLayout<'_>>> = descriptor
            .vertex
            .buffers
            .iter()
            .flatten()
            .zip(&attributes)
            .map(|(buffer, attributes)| {
                buffer.as_ref().map(|buffer| wgpu::VertexBufferLayout {
                    array_stride: buffer.array_stride,
                    step_mode: match buffer.step_mode {
                        Some(wit::GpuVertexStepMode::Instance) => wgpu::VertexStepMode::Instance,
                        Some(wit::GpuVertexStepMode::Vertex) | None => wgpu::VertexStepMode::Vertex,
                    },
                    attributes,
                })
            })
            .collect();

        let inner = match (in_setup && fragment_usable, vertex_module, layout) {
            (true, Some(vertex_module), Ok(layout)) => {
                let vertex_constants: Vec<(&str, f64)> = vertex_constants
                    .iter()
                    .map(|(name, value)| (name.as_str(), *value))
                    .collect();
                let fragment_constants: Vec<(&str, f64)> = fragment
                    .iter()
                    .flat_map(|(_, constants, ..)| constants)
                    .map(|(name, value)| (name.as_str(), *value))
                    .collect();
                let fragment_state =
                    fragment
                        .as_ref()
                        .and_then(|(module, _, entry_point, targets)| {
                            Some(wgpu::FragmentState {
                                module: module.as_ref()?,
                                entry_point: entry_point.as_deref(),
                                compilation_options: wgpu::PipelineCompilationOptions {
                                    constants: &fragment_constants,
                                    zero_initialize_workgroup_memory: true,
                                },
                                targets,
                            })
                        });
                ctx.gpu.validated(CALL, |device, _| {
                    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: descriptor.label.as_deref(),
                        layout: layout.as_ref(),
                        vertex: wgpu::VertexState {
                            module: &vertex_module,
                            entry_point: descriptor.vertex.entry_point.as_deref(),
                            compilation_options: wgpu::PipelineCompilationOptions {
                                constants: &vertex_constants,
                                zero_initialize_workgroup_memory: true,
                            },
                            buffers: &buffers,
                        },
                        primitive: convert::primitive(descriptor.primitive),
                        depth_stencil: descriptor.depth_stencil.map(convert::depth_stencil),
                        multisample: convert::multisample(descriptor.multisample),
                        fragment: fragment_state,
                        multiview_mask: None,
                        cache: None,
                    })
                })
            }
            _ => None,
        };
        ctx.push(RenderPipeline(inner))
    }

    fn create_command_encoder(
        &mut self,
        _device: Resource<Device>,
        descriptor: Option<wit::GpuCommandEncoderDescriptor>,
    ) -> wasmtime::Result<Resource<CommandEncoder>> {
        let mut ctx = ctx(self)?;
        let label = descriptor.and_then(|descriptor| descriptor.label);
        let inner = ctx
            .gpu
            .validated("gpu-device.create-command-encoder", |device, _| {
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: label.as_deref(),
                })
            });
        ctx.push(CommandEncoder(inner))
    }

    fn drop(&mut self, device: Resource<Device>) -> wasmtime::Result<()> {
        ctx(self)?.delete(device).map(drop)
    }
}

impl wit::HostGpuQueue for HostState {
    fn submit(
        &mut self,
        _queue: Resource<Queue>,
        command_buffers: Vec<Resource<CommandBuffer>>,
    ) -> wasmtime::Result<()> {
        const CALL: &str = "gpu-queue.submit";
        let ctx = ctx(self)?;
        let mut commands = Vec::with_capacity(command_buffers.len());
        for buffer in &command_buffers {
            match ctx.table.get_mut(buffer)?.0.take() {
                Some(buffer) => commands.push(buffer),
                None => ctx.gpu.record(
                    CALL,
                    "the command buffer is not valid, or was submitted before",
                ),
            }
        }
        // Through the gate: not while the window is reconfiguring its
        // surface on the same device.
        ctx.gpu.validated(CALL, |_, queue| {
            crate::gate::submit_gate().submit(|| queue.submit(commands));
        });
        Ok(())
    }

    fn write_buffer_with_copy(
        &mut self,
        _queue: Resource<Queue>,
        buffer: Resource<Buffer>,
        buffer_offset: u64,
        data: Vec<u8>,
        data_offset: Option<u64>,
        size: Option<u64>,
    ) -> wasmtime::Result<Result<(), wit::WriteBufferError>> {
        const CALL: &str = "gpu-queue.write-buffer-with-copy";
        let mut ctx = ctx(self)?;
        let start = usize::try_from(data_offset.unwrap_or(0)).unwrap_or(usize::MAX);
        let length = size.map_or(data.len().saturating_sub(start), |size| {
            usize::try_from(size).unwrap_or(usize::MAX)
        });
        let Some(bytes) = data.get(start..start.saturating_add(length)) else {
            return Ok(Err(wit::WriteBufferError {
                kind: wit::WriteBufferErrorKind::OperationError,
                message: format!(
                    "bytes {start} to {} were asked for of {}",
                    start.saturating_add(length),
                    data.len()
                ),
            }));
        };
        if let Some(buffer) = ctx.buffer(CALL, &buffer)? {
            ctx.gpu.validated(CALL, |_, queue| {
                queue.write_buffer(&buffer, buffer_offset, bytes);
            });
        }
        Ok(Ok(()))
    }

    fn write_texture_with_copy(
        &mut self,
        _queue: Resource<Queue>,
        destination: wit::GpuTexelCopyTextureInfo,
        data: Vec<u8>,
        data_layout: wit::GpuTexelCopyBufferLayout,
        size: wit::GpuExtent3D,
    ) -> wasmtime::Result<()> {
        const CALL: &str = "gpu-queue.write-texture-with-copy";
        let mut ctx = ctx(self)?;
        if let Some(destination) = ctx.copy_texture(CALL, &destination)? {
            ctx.gpu.validated(CALL, |_, queue| {
                queue.write_texture(
                    as_ref(&destination),
                    &data,
                    convert::texel_layout(
                        data_layout.offset,
                        data_layout.bytes_per_row,
                        data_layout.rows_per_image,
                    ),
                    convert::extent(size),
                );
            });
        }
        Ok(())
    }

    fn drop(&mut self, queue: Resource<Queue>) -> wasmtime::Result<()> {
        ctx(self)?.delete(queue).map(drop)
    }
}

impl wit::HostGpuBuffer for HostState {
    fn size(&mut self, buffer: Resource<Buffer>) -> wasmtime::Result<u64> {
        Ok(ctx(self)?.table.get(&buffer)?.size)
    }

    fn usage(&mut self, buffer: Resource<Buffer>) -> wasmtime::Result<wit::GpuBufferUsage> {
        Ok(ctx(self)?.table.get(&buffer)?.usage)
    }

    fn destroy(&mut self, buffer: Resource<Buffer>) -> wasmtime::Result<()> {
        let ctx = ctx(self)?;
        let buffer = ctx.table.get_mut(&buffer)?;
        if let Some(inner) = &buffer.inner {
            inner.destroy();
        }
        ctx.gpu.release(std::mem::take(&mut buffer.bytes));
        Ok(())
    }

    fn drop(&mut self, buffer: Resource<Buffer>) -> wasmtime::Result<()> {
        let mut ctx = ctx(self)?;
        let buffer = ctx.delete(buffer)?;
        ctx.gpu.release(buffer.bytes);
        Ok(())
    }
}

impl wit::HostGpuTexture for HostState {
    fn create_view(
        &mut self,
        texture: Resource<Texture>,
        descriptor: Option<wit::GpuTextureViewDescriptor>,
    ) -> wasmtime::Result<Resource<TextureView>> {
        const CALL: &str = "gpu-texture.create-view";
        let mut ctx = ctx(self)?;
        let inner = ctx.texture(CALL, &texture)?.and_then(|texture| {
            let wanted = descriptor.as_ref().map_or_else(
                wgpu::TextureViewDescriptor::default,
                |descriptor| wgpu::TextureViewDescriptor {
                    label: descriptor.label.as_deref(),
                    format: descriptor.format.map(convert::texture_format),
                    dimension: descriptor.dimension.map(convert::view_dimension),
                    usage: descriptor.usage.map(convert::texture_usage),
                    aspect: convert::aspect(descriptor.aspect),
                    base_mip_level: descriptor.base_mip_level.unwrap_or(0),
                    mip_level_count: descriptor.mip_level_count,
                    base_array_layer: descriptor.base_array_layer.unwrap_or(0),
                    array_layer_count: descriptor.array_layer_count,
                },
            );
            ctx.gpu.validated(CALL, |_, _| texture.create_view(&wanted))
        });
        ctx.push(TextureView(inner))
    }

    fn destroy(&mut self, texture: Resource<Texture>) -> wasmtime::Result<()> {
        let ctx = ctx(self)?;
        let texture = ctx.table.get_mut(&texture)?;
        if let Some(inner) = &texture.inner {
            inner.destroy();
        }
        ctx.gpu.release(std::mem::take(&mut texture.bytes));
        Ok(())
    }

    fn width(&mut self, texture: Resource<Texture>) -> wasmtime::Result<u32> {
        Ok(ctx(self)?.table.get(&texture)?.width)
    }

    fn height(&mut self, texture: Resource<Texture>) -> wasmtime::Result<u32> {
        Ok(ctx(self)?.table.get(&texture)?.height)
    }

    fn depth_or_array_layers(&mut self, texture: Resource<Texture>) -> wasmtime::Result<u32> {
        Ok(ctx(self)?.table.get(&texture)?.depth_or_array_layers)
    }

    fn mip_level_count(&mut self, texture: Resource<Texture>) -> wasmtime::Result<u32> {
        Ok(ctx(self)?.table.get(&texture)?.mip_level_count)
    }

    fn sample_count(&mut self, texture: Resource<Texture>) -> wasmtime::Result<u32> {
        Ok(ctx(self)?.table.get(&texture)?.sample_count)
    }

    fn dimension(
        &mut self,
        texture: Resource<Texture>,
    ) -> wasmtime::Result<wit::GpuTextureDimension> {
        Ok(ctx(self)?.table.get(&texture)?.dimension)
    }

    fn format(&mut self, texture: Resource<Texture>) -> wasmtime::Result<wit::GpuTextureFormat> {
        Ok(ctx(self)?.table.get(&texture)?.format)
    }

    fn usage(&mut self, texture: Resource<Texture>) -> wasmtime::Result<wit::GpuTextureUsage> {
        Ok(ctx(self)?.table.get(&texture)?.usage)
    }

    fn texture_binding_view_dimension(
        &mut self,
        texture: Resource<Texture>,
    ) -> wasmtime::Result<Option<wit::GpuTextureViewDimension>> {
        Ok(ctx(self)?.table.get(&texture)?.binding_view_dimension)
    }

    fn drop(&mut self, texture: Resource<Texture>) -> wasmtime::Result<()> {
        let mut ctx = ctx(self)?;
        let texture = ctx.delete(texture)?;
        ctx.gpu.release(texture.bytes);
        Ok(())
    }
}

impl wit::HostGpuCommandEncoder for HostState {
    fn begin_render_pass(
        &mut self,
        encoder: Resource<CommandEncoder>,
        descriptor: wit::GpuRenderPassDescriptor,
    ) -> wasmtime::Result<Resource<RenderPass>> {
        const CALL: &str = "gpu-command-encoder.begin-render-pass";
        let mut ctx = ctx(self)?;
        // The views are taken out first, so that they can be borrowed while
        // the encoder is.
        let mut usable = true;
        let mut colors = Vec::with_capacity(descriptor.color_attachments.len());
        for attachment in &descriptor.color_attachments {
            let Some(attachment) = attachment else {
                colors.push(None);
                continue;
            };
            let view = ctx.view(CALL, &attachment.view)?;
            let resolve = match &attachment.resolve_target {
                Some(target) => {
                    let resolve = ctx.view(CALL, target)?;
                    usable &= resolve.is_some();
                    resolve
                }
                None => None,
            };
            match view {
                Some(view) => colors.push(Some((view, resolve, attachment))),
                None => usable = false,
            }
        }
        let depth = match &descriptor.depth_stencil_attachment {
            Some(attachment) => {
                let view = ctx.view(CALL, &attachment.view)?;
                usable &= view.is_some();
                view.map(|view| (view, attachment))
            }
            None => None,
        };

        let pass = if usable {
            let color_attachments: Vec<Option<wgpu::RenderPassColorAttachment<'_>>> = colors
                .iter()
                .map(|color| {
                    color.as_ref().map(|(view, resolve, attachment)| {
                        wgpu::RenderPassColorAttachment {
                            view,
                            depth_slice: attachment.depth_slice,
                            resolve_target: resolve.as_ref(),
                            ops: wgpu::Operations {
                                load: convert::load(
                                    attachment.load_op,
                                    attachment
                                        .clear_value
                                        .map_or(wgpu::Color::TRANSPARENT, convert::color),
                                ),
                                store: convert::store(attachment.store_op),
                            },
                        }
                    })
                })
                .collect();
            let depth_stencil_attachment =
                depth.as_ref().map(
                    |(view, attachment)| wgpu::RenderPassDepthStencilAttachment {
                        view,
                        depth_ops: attachment.depth_load_op.map(|load| wgpu::Operations {
                            load: convert::load(load, attachment.depth_clear_value.unwrap_or(1.0)),
                            store: attachment
                                .depth_store_op
                                .map_or(wgpu::StoreOp::Store, convert::store),
                        }),
                        stencil_ops: attachment.stencil_load_op.map(|load| wgpu::Operations {
                            load: convert::load(load, attachment.stencil_clear_value.unwrap_or(0)),
                            store: attachment
                                .stencil_store_op
                                .map_or(wgpu::StoreOp::Store, convert::store),
                        }),
                    },
                );
            let wanted = wgpu::RenderPassDescriptor {
                label: descriptor.label.as_deref(),
                color_attachments: &color_attachments,
                depth_stencil_attachment,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            };
            let Ctx { table, gpu, .. } = &mut ctx;
            match &mut table.get_mut(&encoder)?.0 {
                Some(encoder) => gpu.validated(CALL, |_, _| {
                    encoder.begin_render_pass(&wanted).forget_lifetime()
                }),
                None => {
                    gpu.record(CALL, "the command encoder is not valid, or was finished");
                    None
                }
            }
        } else {
            None
        };
        ctx.push(RenderPass(pass))
    }

    fn begin_compute_pass(
        &mut self,
        encoder: Resource<CommandEncoder>,
        descriptor: Option<wit::GpuComputePassDescriptor>,
    ) -> wasmtime::Result<Resource<ComputePass>> {
        const CALL: &str = "gpu-command-encoder.begin-compute-pass";
        let mut ctx = ctx(self)?;
        let label = descriptor.and_then(|descriptor| descriptor.label);
        let Ctx { table, gpu, .. } = &mut ctx;
        let pass = match &mut table.get_mut(&encoder)?.0 {
            Some(encoder) => gpu.validated(CALL, |_, _| {
                encoder
                    .begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: label.as_deref(),
                        timestamp_writes: None,
                    })
                    .forget_lifetime()
            }),
            None => {
                gpu.record(CALL, "the command encoder is not valid, or was finished");
                None
            }
        };
        ctx.push(ComputePass(pass))
    }

    fn copy_buffer_to_buffer(
        &mut self,
        encoder: Resource<CommandEncoder>,
        source: Resource<Buffer>,
        source_offset: Option<u64>,
        destination: Resource<Buffer>,
        destination_offset: Option<u64>,
        size: Option<u64>,
    ) -> wasmtime::Result<()> {
        const CALL: &str = "gpu-command-encoder.copy-buffer-to-buffer";
        let mut ctx = ctx(self)?;
        let source = ctx.buffer(CALL, &source)?;
        let destination = ctx.buffer(CALL, &destination)?;
        let Ctx { table, gpu, .. } = &mut ctx;
        if let (Some(source), Some(destination), Some(encoder)) =
            (source, destination, &mut table.get_mut(&encoder)?.0)
        {
            gpu.validated(CALL, |_, _| {
                encoder.copy_buffer_to_buffer(
                    &source,
                    source_offset.unwrap_or(0),
                    &destination,
                    destination_offset.unwrap_or(0),
                    size,
                );
            });
        }
        Ok(())
    }

    fn copy_buffer_to_texture(
        &mut self,
        encoder: Resource<CommandEncoder>,
        source: wit::GpuTexelCopyBufferInfo,
        destination: wit::GpuTexelCopyTextureInfo,
        copy_size: wit::GpuExtent3D,
    ) -> wasmtime::Result<()> {
        const CALL: &str = "gpu-command-encoder.copy-buffer-to-texture";
        let mut ctx = ctx(self)?;
        let source = ctx.copy_buffer(CALL, &source)?;
        let destination = ctx.copy_texture(CALL, &destination)?;
        let Ctx { table, gpu, .. } = &mut ctx;
        if let (Some(source), Some(destination), Some(encoder)) =
            (source, destination, &mut table.get_mut(&encoder)?.0)
        {
            gpu.validated(CALL, |_, _| {
                encoder.copy_buffer_to_texture(
                    buffer_ref(&source),
                    as_ref(&destination),
                    convert::extent(copy_size),
                );
            });
        }
        Ok(())
    }

    fn copy_texture_to_buffer(
        &mut self,
        encoder: Resource<CommandEncoder>,
        source: wit::GpuTexelCopyTextureInfo,
        destination: wit::GpuTexelCopyBufferInfo,
        copy_size: wit::GpuExtent3D,
    ) -> wasmtime::Result<()> {
        const CALL: &str = "gpu-command-encoder.copy-texture-to-buffer";
        let mut ctx = ctx(self)?;
        let source = ctx.copy_texture(CALL, &source)?;
        let destination = ctx.copy_buffer(CALL, &destination)?;
        let Ctx { table, gpu, .. } = &mut ctx;
        if let (Some(source), Some(destination), Some(encoder)) =
            (source, destination, &mut table.get_mut(&encoder)?.0)
        {
            gpu.validated(CALL, |_, _| {
                encoder.copy_texture_to_buffer(
                    as_ref(&source),
                    buffer_ref(&destination),
                    convert::extent(copy_size),
                );
            });
        }
        Ok(())
    }

    fn copy_texture_to_texture(
        &mut self,
        encoder: Resource<CommandEncoder>,
        source: wit::GpuTexelCopyTextureInfo,
        destination: wit::GpuTexelCopyTextureInfo,
        copy_size: wit::GpuExtent3D,
    ) -> wasmtime::Result<()> {
        const CALL: &str = "gpu-command-encoder.copy-texture-to-texture";
        let mut ctx = ctx(self)?;
        let source = ctx.copy_texture(CALL, &source)?;
        let destination = ctx.copy_texture(CALL, &destination)?;
        let Ctx { table, gpu, .. } = &mut ctx;
        if let (Some(source), Some(destination), Some(encoder)) =
            (source, destination, &mut table.get_mut(&encoder)?.0)
        {
            gpu.validated(CALL, |_, _| {
                encoder.copy_texture_to_texture(
                    as_ref(&source),
                    as_ref(&destination),
                    convert::extent(copy_size),
                );
            });
        }
        Ok(())
    }

    fn clear_buffer(
        &mut self,
        encoder: Resource<CommandEncoder>,
        buffer: Resource<Buffer>,
        offset: Option<u64>,
        size: Option<u64>,
    ) -> wasmtime::Result<()> {
        const CALL: &str = "gpu-command-encoder.clear-buffer";
        let mut ctx = ctx(self)?;
        let buffer = ctx.buffer(CALL, &buffer)?;
        let Ctx { table, gpu, .. } = &mut ctx;
        if let (Some(buffer), Some(encoder)) = (buffer, &mut table.get_mut(&encoder)?.0) {
            gpu.validated(CALL, |_, _| {
                encoder.clear_buffer(&buffer, offset.unwrap_or(0), size);
            });
        }
        Ok(())
    }

    fn finish(
        &mut self,
        encoder: Resource<CommandEncoder>,
        _descriptor: Option<wit::GpuCommandBufferDescriptor>,
    ) -> wasmtime::Result<Resource<CommandBuffer>> {
        const CALL: &str = "gpu-command-encoder.finish";
        let mut ctx = ctx(self)?;
        let commands = match ctx.table.get_mut(&encoder)?.0.take() {
            Some(encoder) => ctx.gpu.validated(CALL, |_, _| encoder.finish()),
            None => {
                ctx.gpu.record(
                    CALL,
                    "the command encoder is not valid, or was finished before",
                );
                None
            }
        };
        ctx.push(CommandBuffer(commands))
    }

    fn drop(&mut self, encoder: Resource<CommandEncoder>) -> wasmtime::Result<()> {
        ctx(self)?.delete(encoder).map(drop)
    }
}

impl wit::HostGpuRenderPassEncoder for HostState {
    fn set_viewport(
        &mut self,
        pass: Resource<RenderPass>,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        min_depth: f32,
        max_depth: f32,
    ) -> wasmtime::Result<()> {
        if let Some(pass) = &mut ctx(self)?.table.get_mut(&pass)?.0 {
            pass.set_viewport(x, y, width, height, min_depth, max_depth);
        }
        Ok(())
    }

    fn set_scissor_rect(
        &mut self,
        pass: Resource<RenderPass>,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> wasmtime::Result<()> {
        if let Some(pass) = &mut ctx(self)?.table.get_mut(&pass)?.0 {
            pass.set_scissor_rect(x, y, width, height);
        }
        Ok(())
    }

    fn set_blend_constant(
        &mut self,
        pass: Resource<RenderPass>,
        color: wit::GpuColor,
    ) -> wasmtime::Result<()> {
        if let Some(pass) = &mut ctx(self)?.table.get_mut(&pass)?.0 {
            pass.set_blend_constant(convert::color(color));
        }
        Ok(())
    }

    fn set_stencil_reference(
        &mut self,
        pass: Resource<RenderPass>,
        reference: u32,
    ) -> wasmtime::Result<()> {
        if let Some(pass) = &mut ctx(self)?.table.get_mut(&pass)?.0 {
            pass.set_stencil_reference(reference);
        }
        Ok(())
    }

    fn end(&mut self, pass: Resource<RenderPass>) -> wasmtime::Result<()> {
        const CALL: &str = "gpu-render-pass-encoder.end";
        let ctx = ctx(self)?;
        match ctx.table.get_mut(&pass)?.0.take() {
            // What the pass was told to do is checked when it ends.
            Some(pass) => {
                ctx.gpu.validated(CALL, |_, _| drop(pass));
            }
            None => ctx
                .gpu
                .record(CALL, "the render pass is not valid, or was ended before"),
        }
        Ok(())
    }

    fn set_bind_group(
        &mut self,
        pass: Resource<RenderPass>,
        index: u32,
        bind_group: Option<Resource<BindGroup>>,
        dynamic_offsets_data: Option<Vec<u32>>,
        dynamic_offsets_data_start: Option<u64>,
        dynamic_offsets_data_length: Option<u32>,
    ) -> wasmtime::Result<Result<(), wit::SetBindGroupError>> {
        const CALL: &str = "gpu-render-pass-encoder.set-bind-group";
        let mut ctx = ctx(self)?;
        let offsets = match dynamic_offsets(
            dynamic_offsets_data,
            dynamic_offsets_data_start,
            dynamic_offsets_data_length,
        ) {
            Ok(offsets) => offsets,
            Err(error) => return Ok(Err(error)),
        };
        let group = match &bind_group {
            Some(group) => {
                let inner = ctx.table.get(group)?.0.clone();
                match ctx.valid(CALL, "bind group", &inner) {
                    Some(group) => Some(group),
                    None => return Ok(Ok(())),
                }
            }
            None => None,
        };
        if let Some(pass) = &mut ctx.table.get_mut(&pass)?.0 {
            pass.set_bind_group(index, group.as_ref(), &offsets);
        }
        Ok(Ok(()))
    }

    fn set_pipeline(
        &mut self,
        pass: Resource<RenderPass>,
        pipeline: Resource<RenderPipeline>,
    ) -> wasmtime::Result<()> {
        let mut ctx = ctx(self)?;
        let inner = ctx.table.get(&pipeline)?.0.clone();
        let pipeline = ctx.valid(
            "gpu-render-pass-encoder.set-pipeline",
            "render pipeline",
            &inner,
        );
        if let (Some(pipeline), Some(pass)) = (pipeline, &mut ctx.table.get_mut(&pass)?.0) {
            pass.set_pipeline(&pipeline);
        }
        Ok(())
    }

    fn set_index_buffer(
        &mut self,
        pass: Resource<RenderPass>,
        buffer: Resource<Buffer>,
        index_format: wit::GpuIndexFormat,
        offset: Option<u64>,
        size: Option<u64>,
    ) -> wasmtime::Result<()> {
        let mut ctx = ctx(self)?;
        let buffer = ctx.buffer("gpu-render-pass-encoder.set-index-buffer", &buffer)?;
        if let (Some(buffer), Some(pass)) = (buffer, &mut ctx.table.get_mut(&pass)?.0) {
            pass.set_index_buffer(
                slice(&buffer, offset, size),
                convert::index_format(index_format),
            );
        }
        Ok(())
    }

    fn set_vertex_buffer(
        &mut self,
        pass: Resource<RenderPass>,
        slot: u32,
        buffer: Option<Resource<Buffer>>,
        offset: Option<u64>,
        size: Option<u64>,
    ) -> wasmtime::Result<()> {
        let mut ctx = ctx(self)?;
        // Without a buffer the slot is left as it is: a draw that needs it
        // is then not valid, which is found when the pass ends.
        let Some(buffer) = buffer else { return Ok(()) };
        let buffer = ctx.buffer("gpu-render-pass-encoder.set-vertex-buffer", &buffer)?;
        if let (Some(buffer), Some(pass)) = (buffer, &mut ctx.table.get_mut(&pass)?.0) {
            pass.set_vertex_buffer(slot, slice(&buffer, offset, size));
        }
        Ok(())
    }

    fn draw(
        &mut self,
        pass: Resource<RenderPass>,
        vertex_count: u32,
        instance_count: Option<u32>,
        first_vertex: Option<u32>,
        first_instance: Option<u32>,
    ) -> wasmtime::Result<()> {
        if let Some(pass) = &mut ctx(self)?.table.get_mut(&pass)?.0 {
            let first_vertex = first_vertex.unwrap_or(0);
            let first_instance = first_instance.unwrap_or(0);
            pass.draw(
                first_vertex..first_vertex.saturating_add(vertex_count),
                first_instance..first_instance.saturating_add(instance_count.unwrap_or(1)),
            );
        }
        Ok(())
    }

    fn draw_indexed(
        &mut self,
        pass: Resource<RenderPass>,
        index_count: u32,
        instance_count: Option<u32>,
        first_index: Option<u32>,
        base_vertex: Option<i32>,
        first_instance: Option<u32>,
    ) -> wasmtime::Result<()> {
        if let Some(pass) = &mut ctx(self)?.table.get_mut(&pass)?.0 {
            let first_index = first_index.unwrap_or(0);
            let first_instance = first_instance.unwrap_or(0);
            pass.draw_indexed(
                first_index..first_index.saturating_add(index_count),
                base_vertex.unwrap_or(0),
                first_instance..first_instance.saturating_add(instance_count.unwrap_or(1)),
            );
        }
        Ok(())
    }

    fn draw_indirect(
        &mut self,
        pass: Resource<RenderPass>,
        indirect_buffer: Resource<Buffer>,
        indirect_offset: u64,
    ) -> wasmtime::Result<()> {
        let mut ctx = ctx(self)?;
        let buffer = ctx.buffer("gpu-render-pass-encoder.draw-indirect", &indirect_buffer)?;
        if let (Some(buffer), Some(pass)) = (buffer, &mut ctx.table.get_mut(&pass)?.0) {
            pass.draw_indirect(&buffer, indirect_offset);
        }
        Ok(())
    }

    fn draw_indexed_indirect(
        &mut self,
        pass: Resource<RenderPass>,
        indirect_buffer: Resource<Buffer>,
        indirect_offset: u64,
    ) -> wasmtime::Result<()> {
        let mut ctx = ctx(self)?;
        let buffer = ctx.buffer(
            "gpu-render-pass-encoder.draw-indexed-indirect",
            &indirect_buffer,
        )?;
        if let (Some(buffer), Some(pass)) = (buffer, &mut ctx.table.get_mut(&pass)?.0) {
            pass.draw_indexed_indirect(&buffer, indirect_offset);
        }
        Ok(())
    }

    fn drop(&mut self, pass: Resource<RenderPass>) -> wasmtime::Result<()> {
        let mut ctx = ctx(self)?;
        // A pass let go of without being ended is ended here, and checked.
        if let Some(pass) = ctx.delete(pass)?.0 {
            ctx.gpu
                .validated("gpu-render-pass-encoder.end", |_, _| drop(pass));
        }
        Ok(())
    }
}

impl wit::HostGpuComputePassEncoder for HostState {
    fn set_pipeline(
        &mut self,
        pass: Resource<ComputePass>,
        pipeline: Resource<ComputePipeline>,
    ) -> wasmtime::Result<()> {
        let mut ctx = ctx(self)?;
        let inner = ctx.table.get(&pipeline)?.0.clone();
        let pipeline = ctx.valid(
            "gpu-compute-pass-encoder.set-pipeline",
            "compute pipeline",
            &inner,
        );
        if let (Some(pipeline), Some(pass)) = (pipeline, &mut ctx.table.get_mut(&pass)?.0) {
            pass.set_pipeline(&pipeline);
        }
        Ok(())
    }

    fn dispatch_workgroups(
        &mut self,
        pass: Resource<ComputePass>,
        workgroup_count_x: u32,
        workgroup_count_y: Option<u32>,
        workgroup_count_z: Option<u32>,
    ) -> wasmtime::Result<()> {
        if let Some(pass) = &mut ctx(self)?.table.get_mut(&pass)?.0 {
            pass.dispatch_workgroups(
                workgroup_count_x,
                workgroup_count_y.unwrap_or(1),
                workgroup_count_z.unwrap_or(1),
            );
        }
        Ok(())
    }

    fn dispatch_workgroups_indirect(
        &mut self,
        pass: Resource<ComputePass>,
        indirect_buffer: Resource<Buffer>,
        indirect_offset: u64,
    ) -> wasmtime::Result<()> {
        let mut ctx = ctx(self)?;
        let buffer = ctx.buffer(
            "gpu-compute-pass-encoder.dispatch-workgroups-indirect",
            &indirect_buffer,
        )?;
        if let (Some(buffer), Some(pass)) = (buffer, &mut ctx.table.get_mut(&pass)?.0) {
            pass.dispatch_workgroups_indirect(&buffer, indirect_offset);
        }
        Ok(())
    }

    fn end(&mut self, pass: Resource<ComputePass>) -> wasmtime::Result<()> {
        const CALL: &str = "gpu-compute-pass-encoder.end";
        let ctx = ctx(self)?;
        match ctx.table.get_mut(&pass)?.0.take() {
            Some(pass) => {
                ctx.gpu.validated(CALL, |_, _| drop(pass));
            }
            None => ctx
                .gpu
                .record(CALL, "the compute pass is not valid, or was ended before"),
        }
        Ok(())
    }

    fn set_bind_group(
        &mut self,
        pass: Resource<ComputePass>,
        index: u32,
        bind_group: Option<Resource<BindGroup>>,
        dynamic_offsets_data: Option<Vec<u32>>,
        dynamic_offsets_data_start: Option<u64>,
        dynamic_offsets_data_length: Option<u32>,
    ) -> wasmtime::Result<Result<(), wit::SetBindGroupError>> {
        const CALL: &str = "gpu-compute-pass-encoder.set-bind-group";
        let mut ctx = ctx(self)?;
        let offsets = match dynamic_offsets(
            dynamic_offsets_data,
            dynamic_offsets_data_start,
            dynamic_offsets_data_length,
        ) {
            Ok(offsets) => offsets,
            Err(error) => return Ok(Err(error)),
        };
        let group = match &bind_group {
            Some(group) => {
                let inner = ctx.table.get(group)?.0.clone();
                match ctx.valid(CALL, "bind group", &inner) {
                    Some(group) => Some(group),
                    None => return Ok(Ok(())),
                }
            }
            None => None,
        };
        if let Some(pass) = &mut ctx.table.get_mut(&pass)?.0 {
            pass.set_bind_group(index, group.as_ref(), &offsets);
        }
        Ok(Ok(()))
    }

    fn drop(&mut self, pass: Resource<ComputePass>) -> wasmtime::Result<()> {
        let mut ctx = ctx(self)?;
        if let Some(pass) = ctx.delete(pass)?.0 {
            ctx.gpu
                .validated("gpu-compute-pass-encoder.end", |_, _| drop(pass));
        }
        Ok(())
    }
}

impl wit::HostGpuRenderPipeline for HostState {
    fn get_bind_group_layout(
        &mut self,
        pipeline: Resource<RenderPipeline>,
        index: u32,
    ) -> wasmtime::Result<Resource<BindGroupLayout>> {
        const CALL: &str = "gpu-render-pipeline.get-bind-group-layout";
        let mut ctx = ctx(self)?;
        let inner = ctx.table.get(&pipeline)?.0.clone();
        let layout = ctx
            .valid(CALL, "render pipeline", &inner)
            .and_then(|pipeline| {
                ctx.gpu
                    .validated(CALL, |_, _| pipeline.get_bind_group_layout(index))
            });
        ctx.push(BindGroupLayout(layout))
    }

    fn drop(&mut self, pipeline: Resource<RenderPipeline>) -> wasmtime::Result<()> {
        ctx(self)?.delete(pipeline).map(drop)
    }
}

impl wit::HostGpuComputePipeline for HostState {
    fn get_bind_group_layout(
        &mut self,
        pipeline: Resource<ComputePipeline>,
        index: u32,
    ) -> wasmtime::Result<Resource<BindGroupLayout>> {
        const CALL: &str = "gpu-compute-pipeline.get-bind-group-layout";
        let mut ctx = ctx(self)?;
        let inner = ctx.table.get(&pipeline)?.0.clone();
        let layout = ctx
            .valid(CALL, "compute pipeline", &inner)
            .and_then(|pipeline| {
                ctx.gpu
                    .validated(CALL, |_, _| pipeline.get_bind_group_layout(index))
            });
        ctx.push(BindGroupLayout(layout))
    }

    fn drop(&mut self, pipeline: Resource<ComputePipeline>) -> wasmtime::Result<()> {
        ctx(self)?.delete(pipeline).map(drop)
    }
}

impl wit::HostGpuSupportedFeatures for HostState {
    fn has(
        &mut self,
        _features: Resource<SupportedFeatures>,
        value: String,
    ) -> wasmtime::Result<bool> {
        // The virtual device has the core of WebGPU and nothing optional.
        Ok(value == "core-features-and-limits")
    }

    fn drop(&mut self, features: Resource<SupportedFeatures>) -> wasmtime::Result<()> {
        ctx(self)?.delete(features).map(drop)
    }
}

impl wit::HostGpuSupportedLimits for HostState {
    fn max_texture_dimension1_d(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_texture_dimension_1d)
    }

    fn max_texture_dimension2_d(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_texture_dimension_2d)
    }

    fn max_texture_dimension3_d(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_texture_dimension_3d)
    }

    fn max_texture_array_layers(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_texture_array_layers)
    }

    fn max_bind_groups(&mut self, _limits: Resource<SupportedLimits>) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_bind_groups)
    }

    fn max_bind_groups_plus_vertex_buffers(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_bind_groups_plus_vertex_buffers)
    }

    fn max_bindings_per_bind_group(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_bindings_per_bind_group)
    }

    fn max_dynamic_uniform_buffers_per_pipeline_layout(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_dynamic_uniform_buffers_per_pipeline_layout)
    }

    fn max_dynamic_storage_buffers_per_pipeline_layout(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_dynamic_storage_buffers_per_pipeline_layout)
    }

    fn max_sampled_textures_per_shader_stage(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_sampled_textures_per_shader_stage)
    }

    fn max_samplers_per_shader_stage(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_samplers_per_shader_stage)
    }

    fn max_storage_buffers_per_shader_stage(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_storage_buffers_per_shader_stage)
    }

    fn max_storage_buffers_in_vertex_stage(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_storage_buffers_per_shader_stage)
    }

    fn max_storage_buffers_in_fragment_stage(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_storage_buffers_per_shader_stage)
    }

    fn max_storage_textures_per_shader_stage(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_storage_textures_per_shader_stage)
    }

    fn max_storage_textures_in_vertex_stage(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_storage_textures_per_shader_stage)
    }

    fn max_storage_textures_in_fragment_stage(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_storage_textures_per_shader_stage)
    }

    fn max_uniform_buffers_per_shader_stage(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_uniform_buffers_per_shader_stage)
    }

    fn max_uniform_buffer_binding_size(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u64> {
        Ok(virtual_limits().max_uniform_buffer_binding_size)
    }

    fn max_storage_buffer_binding_size(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u64> {
        Ok(virtual_limits().max_storage_buffer_binding_size)
    }

    fn min_uniform_buffer_offset_alignment(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().min_uniform_buffer_offset_alignment)
    }

    fn min_storage_buffer_offset_alignment(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().min_storage_buffer_offset_alignment)
    }

    fn max_vertex_buffers(&mut self, _limits: Resource<SupportedLimits>) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_vertex_buffers)
    }

    fn max_buffer_size(&mut self, _limits: Resource<SupportedLimits>) -> wasmtime::Result<u64> {
        Ok(virtual_limits().max_buffer_size)
    }

    fn max_vertex_attributes(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_vertex_attributes)
    }

    fn max_vertex_buffer_array_stride(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_vertex_buffer_array_stride)
    }

    fn max_inter_stage_shader_variables(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_inter_stage_shader_variables)
    }

    fn max_color_attachments(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_color_attachments)
    }

    fn max_color_attachment_bytes_per_sample(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_color_attachment_bytes_per_sample)
    }

    fn max_compute_workgroup_storage_size(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_compute_workgroup_storage_size)
    }

    fn max_compute_invocations_per_workgroup(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_compute_invocations_per_workgroup)
    }

    fn max_compute_workgroup_size_x(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_compute_workgroup_size_x)
    }

    fn max_compute_workgroup_size_y(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_compute_workgroup_size_y)
    }

    fn max_compute_workgroup_size_z(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_compute_workgroup_size_z)
    }

    fn max_compute_workgroups_per_dimension(
        &mut self,
        _limits: Resource<SupportedLimits>,
    ) -> wasmtime::Result<u32> {
        Ok(virtual_limits().max_compute_workgroups_per_dimension)
    }

    fn drop(&mut self, limits: Resource<SupportedLimits>) -> wasmtime::Result<()> {
        ctx(self)?.delete(limits).map(drop)
    }
}

impl wit::HostRecordGpuPipelineConstantValue for HostState {
    fn new(&mut self) -> wasmtime::Result<Resource<PipelineConstants>> {
        ctx(self)?.push(PipelineConstants::default())
    }

    fn add(
        &mut self,
        constants: Resource<PipelineConstants>,
        key: String,
        value: f64,
    ) -> wasmtime::Result<()> {
        let constants = &mut ctx(self)?.table.get_mut(&constants)?.0;
        match constants.iter_mut().find(|(existing, _)| *existing == key) {
            Some(existing) => existing.1 = value,
            None => constants.push((key, value)),
        }
        Ok(())
    }

    fn get(
        &mut self,
        constants: Resource<PipelineConstants>,
        key: String,
    ) -> wasmtime::Result<Option<f64>> {
        let constants = &ctx(self)?.table.get(&constants)?.0;
        Ok(constants
            .iter()
            .find(|(existing, _)| *existing == key)
            .map(|(_, value)| *value))
    }

    fn has(
        &mut self,
        constants: Resource<PipelineConstants>,
        key: String,
    ) -> wasmtime::Result<bool> {
        let constants = &ctx(self)?.table.get(&constants)?.0;
        Ok(constants.iter().any(|(existing, _)| *existing == key))
    }

    fn remove(
        &mut self,
        constants: Resource<PipelineConstants>,
        key: String,
    ) -> wasmtime::Result<()> {
        ctx(self)?
            .table
            .get_mut(&constants)?
            .0
            .retain(|(existing, _)| *existing != key);
        Ok(())
    }

    fn keys(&mut self, constants: Resource<PipelineConstants>) -> wasmtime::Result<Vec<String>> {
        let constants = &ctx(self)?.table.get(&constants)?.0;
        Ok(constants.iter().map(|(key, _)| key.clone()).collect())
    }

    fn values(&mut self, constants: Resource<PipelineConstants>) -> wasmtime::Result<Vec<f64>> {
        let constants = &ctx(self)?.table.get(&constants)?.0;
        Ok(constants.iter().map(|(_, value)| *value).collect())
    }

    fn entries(
        &mut self,
        constants: Resource<PipelineConstants>,
    ) -> wasmtime::Result<Vec<(String, f64)>> {
        Ok(ctx(self)?.table.get(&constants)?.0.clone())
    }

    fn drop(&mut self, constants: Resource<PipelineConstants>) -> wasmtime::Result<()> {
        ctx(self)?.delete(constants).map(drop)
    }
}

impl wit::HostGpuTextureView for HostState {
    fn drop(&mut self, view: Resource<TextureView>) -> wasmtime::Result<()> {
        ctx(self)?.delete(view).map(drop)
    }
}

impl wit::HostGpuSampler for HostState {
    fn drop(&mut self, sampler: Resource<Sampler>) -> wasmtime::Result<()> {
        ctx(self)?.delete(sampler).map(drop)
    }
}

impl wit::HostGpuShaderModule for HostState {
    fn drop(&mut self, module: Resource<ShaderModule>) -> wasmtime::Result<()> {
        ctx(self)?.delete(module).map(drop)
    }
}

impl wit::HostGpuBindGroup for HostState {
    fn drop(&mut self, group: Resource<BindGroup>) -> wasmtime::Result<()> {
        ctx(self)?.delete(group).map(drop)
    }
}

impl wit::HostGpuBindGroupLayout for HostState {
    fn drop(&mut self, layout: Resource<BindGroupLayout>) -> wasmtime::Result<()> {
        ctx(self)?.delete(layout).map(drop)
    }
}

impl wit::HostGpuPipelineLayout for HostState {
    fn drop(&mut self, layout: Resource<PipelineLayout>) -> wasmtime::Result<()> {
        ctx(self)?.delete(layout).map(drop)
    }
}

impl wit::HostGpuCommandBuffer for HostState {
    fn drop(&mut self, commands: Resource<CommandBuffer>) -> wasmtime::Result<()> {
        ctx(self)?.delete(commands).map(drop)
    }
}
