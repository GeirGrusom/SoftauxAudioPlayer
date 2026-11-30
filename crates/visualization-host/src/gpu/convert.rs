//! From the interface's types to wgpu's. Where the interface leaves a value
//! out, WebGPU's default is used.

use std::num::NonZeroU64;

use crate::bindings::gpu as wit;

pub fn texture_format(format: wit::GpuTextureFormat) -> wgpu::TextureFormat {
    use wgpu::TextureFormat as F;
    use wit::GpuTextureFormat as W;
    match format {
        W::R8unorm => F::R8Unorm,
        W::R8snorm => F::R8Snorm,
        W::R8uint => F::R8Uint,
        W::R8sint => F::R8Sint,
        W::R16unorm => F::R16Unorm,
        W::R16snorm => F::R16Snorm,
        W::R16uint => F::R16Uint,
        W::R16sint => F::R16Sint,
        W::R16float => F::R16Float,
        W::Rg8unorm => F::Rg8Unorm,
        W::Rg8snorm => F::Rg8Snorm,
        W::Rg8uint => F::Rg8Uint,
        W::Rg8sint => F::Rg8Sint,
        W::R32uint => F::R32Uint,
        W::R32sint => F::R32Sint,
        W::R32float => F::R32Float,
        W::Rg16unorm => F::Rg16Unorm,
        W::Rg16snorm => F::Rg16Snorm,
        W::Rg16uint => F::Rg16Uint,
        W::Rg16sint => F::Rg16Sint,
        W::Rg16float => F::Rg16Float,
        W::Rgba8unorm => F::Rgba8Unorm,
        W::Rgba8unormSrgb => F::Rgba8UnormSrgb,
        W::Rgba8snorm => F::Rgba8Snorm,
        W::Rgba8uint => F::Rgba8Uint,
        W::Rgba8sint => F::Rgba8Sint,
        W::Bgra8unorm => F::Bgra8Unorm,
        W::Bgra8unormSrgb => F::Bgra8UnormSrgb,
        W::Rgb9e5ufloat => F::Rgb9e5Ufloat,
        W::Rgb10a2uint => F::Rgb10a2Uint,
        W::Rgb10a2unorm => F::Rgb10a2Unorm,
        W::Rg11b10ufloat => F::Rg11b10Ufloat,
        W::Rg32uint => F::Rg32Uint,
        W::Rg32sint => F::Rg32Sint,
        W::Rg32float => F::Rg32Float,
        W::Rgba16unorm => F::Rgba16Unorm,
        W::Rgba16snorm => F::Rgba16Snorm,
        W::Rgba16uint => F::Rgba16Uint,
        W::Rgba16sint => F::Rgba16Sint,
        W::Rgba16float => F::Rgba16Float,
        W::Rgba32uint => F::Rgba32Uint,
        W::Rgba32sint => F::Rgba32Sint,
        W::Rgba32float => F::Rgba32Float,
        W::Stencil8 => F::Stencil8,
        W::Depth16unorm => F::Depth16Unorm,
        W::Depth24plus => F::Depth24Plus,
        W::Depth24plusStencil8 => F::Depth24PlusStencil8,
        W::Depth32float => F::Depth32Float,
        W::Depth32floatStencil8 => F::Depth32FloatStencil8,
        W::Bc1RgbaUnorm => F::Bc1RgbaUnorm,
        W::Bc1RgbaUnormSrgb => F::Bc1RgbaUnormSrgb,
        W::Bc2RgbaUnorm => F::Bc2RgbaUnorm,
        W::Bc2RgbaUnormSrgb => F::Bc2RgbaUnormSrgb,
        W::Bc3RgbaUnorm => F::Bc3RgbaUnorm,
        W::Bc3RgbaUnormSrgb => F::Bc3RgbaUnormSrgb,
        W::Bc4RUnorm => F::Bc4RUnorm,
        W::Bc4RSnorm => F::Bc4RSnorm,
        W::Bc5RgUnorm => F::Bc5RgUnorm,
        W::Bc5RgSnorm => F::Bc5RgSnorm,
        W::Bc6hRgbUfloat => F::Bc6hRgbUfloat,
        W::Bc6hRgbFloat => F::Bc6hRgbFloat,
        W::Bc7RgbaUnorm => F::Bc7RgbaUnorm,
        W::Bc7RgbaUnormSrgb => F::Bc7RgbaUnormSrgb,
        W::Etc2Rgb8unorm => F::Etc2Rgb8Unorm,
        W::Etc2Rgb8unormSrgb => F::Etc2Rgb8UnormSrgb,
        W::Etc2Rgb8a1unorm => F::Etc2Rgb8A1Unorm,
        W::Etc2Rgb8a1unormSrgb => F::Etc2Rgb8A1UnormSrgb,
        W::Etc2Rgba8unorm => F::Etc2Rgba8Unorm,
        W::Etc2Rgba8unormSrgb => F::Etc2Rgba8UnormSrgb,
        W::EacR11unorm => F::EacR11Unorm,
        W::EacR11snorm => F::EacR11Snorm,
        W::EacRg11unorm => F::EacRg11Unorm,
        W::EacRg11snorm => F::EacRg11Snorm,
        W::Astc4x4Unorm => F::Astc {
            block: wgpu::AstcBlock::B4x4,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc4x4UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B4x4,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        W::Astc5x4Unorm => F::Astc {
            block: wgpu::AstcBlock::B5x4,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc5x4UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B5x4,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        W::Astc5x5Unorm => F::Astc {
            block: wgpu::AstcBlock::B5x5,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc5x5UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B5x5,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        W::Astc6x5Unorm => F::Astc {
            block: wgpu::AstcBlock::B6x5,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc6x5UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B6x5,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        W::Astc6x6Unorm => F::Astc {
            block: wgpu::AstcBlock::B6x6,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc6x6UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B6x6,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        W::Astc8x5Unorm => F::Astc {
            block: wgpu::AstcBlock::B8x5,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc8x5UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B8x5,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        W::Astc8x6Unorm => F::Astc {
            block: wgpu::AstcBlock::B8x6,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc8x6UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B8x6,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        W::Astc8x8Unorm => F::Astc {
            block: wgpu::AstcBlock::B8x8,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc8x8UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B8x8,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        W::Astc10x5Unorm => F::Astc {
            block: wgpu::AstcBlock::B10x5,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc10x5UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B10x5,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        W::Astc10x6Unorm => F::Astc {
            block: wgpu::AstcBlock::B10x6,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc10x6UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B10x6,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        W::Astc10x8Unorm => F::Astc {
            block: wgpu::AstcBlock::B10x8,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc10x8UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B10x8,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        W::Astc10x10Unorm => F::Astc {
            block: wgpu::AstcBlock::B10x10,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc10x10UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B10x10,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        W::Astc12x10Unorm => F::Astc {
            block: wgpu::AstcBlock::B12x10,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc12x10UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B12x10,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        W::Astc12x12Unorm => F::Astc {
            block: wgpu::AstcBlock::B12x12,
            channel: wgpu::AstcChannel::Unorm,
        },
        W::Astc12x12UnormSrgb => F::Astc {
            block: wgpu::AstcBlock::B12x12,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
    }
}

pub fn vertex_format(format: wit::GpuVertexFormat) -> wgpu::VertexFormat {
    use wgpu::VertexFormat as V;
    use wit::GpuVertexFormat as W;
    match format {
        W::Uint8 => V::Uint8,
        W::Uint8x2 => V::Uint8x2,
        W::Uint8x4 => V::Uint8x4,
        W::Sint8 => V::Sint8,
        W::Sint8x2 => V::Sint8x2,
        W::Sint8x4 => V::Sint8x4,
        W::Unorm8 => V::Unorm8,
        W::Unorm8x2 => V::Unorm8x2,
        W::Unorm8x4 => V::Unorm8x4,
        W::Snorm8 => V::Snorm8,
        W::Snorm8x2 => V::Snorm8x2,
        W::Snorm8x4 => V::Snorm8x4,
        W::Uint16 => V::Uint16,
        W::Uint16x2 => V::Uint16x2,
        W::Uint16x4 => V::Uint16x4,
        W::Sint16 => V::Sint16,
        W::Sint16x2 => V::Sint16x2,
        W::Sint16x4 => V::Sint16x4,
        W::Unorm16 => V::Unorm16,
        W::Unorm16x2 => V::Unorm16x2,
        W::Unorm16x4 => V::Unorm16x4,
        W::Snorm16 => V::Snorm16,
        W::Snorm16x2 => V::Snorm16x2,
        W::Snorm16x4 => V::Snorm16x4,
        W::Float16 => V::Float16,
        W::Float16x2 => V::Float16x2,
        W::Float16x4 => V::Float16x4,
        W::Float32 => V::Float32,
        W::Float32x2 => V::Float32x2,
        W::Float32x3 => V::Float32x3,
        W::Float32x4 => V::Float32x4,
        W::Uint32 => V::Uint32,
        W::Uint32x2 => V::Uint32x2,
        W::Uint32x3 => V::Uint32x3,
        W::Uint32x4 => V::Uint32x4,
        W::Sint32 => V::Sint32,
        W::Sint32x2 => V::Sint32x2,
        W::Sint32x3 => V::Sint32x3,
        W::Sint32x4 => V::Sint32x4,
        W::Unorm1010102 => V::Unorm10_10_10_2,
        W::Unorm8x4Bgra => V::Unorm8x4Bgra,
    }
}

pub fn buffer_usage(usage: wit::GpuBufferUsage) -> wgpu::BufferUsages {
    use wgpu::BufferUsages as U;
    use wit::GpuBufferUsage as W;
    let mut out = U::empty();
    for (flag, to) in [
        (W::COPY_SRC, U::COPY_SRC),
        (W::COPY_DST, U::COPY_DST),
        (W::INDEX, U::INDEX),
        (W::VERTEX, U::VERTEX),
        (W::UNIFORM, U::UNIFORM),
        (W::STORAGE, U::STORAGE),
        (W::INDIRECT, U::INDIRECT),
    ] {
        if usage.contains(flag) {
            out |= to;
        }
    }
    out
}

pub fn texture_usage(usage: wit::GpuTextureUsage) -> wgpu::TextureUsages {
    use wgpu::TextureUsages as U;
    use wit::GpuTextureUsage as W;
    let mut out = U::empty();
    for (flag, to) in [
        (W::COPY_SRC, U::COPY_SRC),
        (W::COPY_DST, U::COPY_DST),
        (W::TEXTURE_BINDING, U::TEXTURE_BINDING),
        (W::STORAGE_BINDING, U::STORAGE_BINDING),
        (W::RENDER_ATTACHMENT, U::RENDER_ATTACHMENT),
        (W::TRANSIENT_ATTACHMENT, U::TRANSIENT_ATTACHMENT),
    ] {
        if usage.contains(flag) {
            out |= to;
        }
    }
    out
}

pub fn shader_stages(stages: wit::GpuShaderStage) -> wgpu::ShaderStages {
    use wgpu::ShaderStages as S;
    use wit::GpuShaderStage as W;
    let mut out = S::empty();
    for (flag, to) in [
        (W::VERTEX, S::VERTEX),
        (W::FRAGMENT, S::FRAGMENT),
        (W::COMPUTE, S::COMPUTE),
    ] {
        if stages.contains(flag) {
            out |= to;
        }
    }
    out
}

pub fn color_writes(mask: Option<wit::GpuColorWrite>) -> wgpu::ColorWrites {
    use wgpu::ColorWrites as C;
    use wit::GpuColorWrite as W;
    let Some(mask) = mask else { return C::ALL };
    let mut out = C::empty();
    for (flag, to) in [
        (W::RED, C::RED),
        (W::GREEN, C::GREEN),
        (W::BLUE, C::BLUE),
        (W::ALPHA, C::ALPHA),
        (W::ALL, C::ALL),
    ] {
        if mask.contains(flag) {
            out |= to;
        }
    }
    out
}

pub fn extent(size: wit::GpuExtent3D) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: size.width,
        height: size.height.unwrap_or(1),
        depth_or_array_layers: size.depth_or_array_layers.unwrap_or(1),
    }
}

pub fn origin(origin: Option<wit::GpuOrigin3D>) -> wgpu::Origin3d {
    origin.map_or(wgpu::Origin3d::ZERO, |origin| wgpu::Origin3d {
        x: origin.x.unwrap_or(0),
        y: origin.y.unwrap_or(0),
        z: origin.z.unwrap_or(0),
    })
}

pub fn color(color: wit::GpuColor) -> wgpu::Color {
    wgpu::Color {
        r: color.r,
        g: color.g,
        b: color.b,
        a: color.a,
    }
}

pub fn texture_dimension(dimension: Option<wit::GpuTextureDimension>) -> wgpu::TextureDimension {
    match dimension {
        Some(wit::GpuTextureDimension::D1) => wgpu::TextureDimension::D1,
        Some(wit::GpuTextureDimension::D3) => wgpu::TextureDimension::D3,
        Some(wit::GpuTextureDimension::D2) | None => wgpu::TextureDimension::D2,
    }
}

pub fn view_dimension(dimension: wit::GpuTextureViewDimension) -> wgpu::TextureViewDimension {
    use wgpu::TextureViewDimension as D;
    use wit::GpuTextureViewDimension as W;
    match dimension {
        W::D1 => D::D1,
        W::D2 => D::D2,
        W::D2Array => D::D2Array,
        W::Cube => D::Cube,
        W::CubeArray => D::CubeArray,
        W::D3 => D::D3,
    }
}

pub fn aspect(aspect: Option<wit::GpuTextureAspect>) -> wgpu::TextureAspect {
    match aspect {
        Some(wit::GpuTextureAspect::StencilOnly) => wgpu::TextureAspect::StencilOnly,
        Some(wit::GpuTextureAspect::DepthOnly) => wgpu::TextureAspect::DepthOnly,
        Some(wit::GpuTextureAspect::All) | None => wgpu::TextureAspect::All,
    }
}

pub fn address_mode(mode: Option<wit::GpuAddressMode>) -> wgpu::AddressMode {
    match mode {
        Some(wit::GpuAddressMode::Repeat) => wgpu::AddressMode::Repeat,
        Some(wit::GpuAddressMode::MirrorRepeat) => wgpu::AddressMode::MirrorRepeat,
        Some(wit::GpuAddressMode::ClampToEdge) | None => wgpu::AddressMode::ClampToEdge,
    }
}

pub fn filter_mode(mode: Option<wit::GpuFilterMode>) -> wgpu::FilterMode {
    match mode {
        Some(wit::GpuFilterMode::Linear) => wgpu::FilterMode::Linear,
        Some(wit::GpuFilterMode::Nearest) | None => wgpu::FilterMode::Nearest,
    }
}

pub fn mipmap_filter_mode(mode: Option<wit::GpuMipmapFilterMode>) -> wgpu::MipmapFilterMode {
    match mode {
        Some(wit::GpuMipmapFilterMode::Linear) => wgpu::MipmapFilterMode::Linear,
        Some(wit::GpuMipmapFilterMode::Nearest) | None => wgpu::MipmapFilterMode::Nearest,
    }
}

pub fn compare(function: wit::GpuCompareFunction) -> wgpu::CompareFunction {
    use wgpu::CompareFunction as C;
    use wit::GpuCompareFunction as W;
    match function {
        W::Never => C::Never,
        W::Less => C::Less,
        W::Equal => C::Equal,
        W::LessEqual => C::LessEqual,
        W::Greater => C::Greater,
        W::NotEqual => C::NotEqual,
        W::GreaterEqual => C::GreaterEqual,
        W::Always => C::Always,
    }
}

pub fn sampler<'a>(
    descriptor: Option<&'a wit::GpuSamplerDescriptor>,
) -> wgpu::SamplerDescriptor<'a> {
    let Some(descriptor) = descriptor else {
        return wgpu::SamplerDescriptor::default();
    };
    wgpu::SamplerDescriptor {
        label: descriptor.label.as_deref(),
        address_mode_u: address_mode(descriptor.address_mode_u),
        address_mode_v: address_mode(descriptor.address_mode_v),
        address_mode_w: address_mode(descriptor.address_mode_w),
        mag_filter: filter_mode(descriptor.mag_filter),
        min_filter: filter_mode(descriptor.min_filter),
        mipmap_filter: mipmap_filter_mode(descriptor.mipmap_filter),
        lod_min_clamp: descriptor.lod_min_clamp.unwrap_or(0.0),
        lod_max_clamp: descriptor.lod_max_clamp.unwrap_or(32.0),
        compare: descriptor.compare.map(compare),
        anisotropy_clamp: descriptor.max_anisotropy.unwrap_or(1),
        border_color: None,
    }
}

fn sample_type(kind: Option<wit::GpuTextureSampleType>) -> wgpu::TextureSampleType {
    use wgpu::TextureSampleType as T;
    use wit::GpuTextureSampleType as W;
    match kind {
        Some(W::UnfilterableFloat) => T::Float { filterable: false },
        Some(W::Depth) => T::Depth,
        Some(W::Sint) => T::Sint,
        Some(W::Uint) => T::Uint,
        Some(W::Float) | None => T::Float { filterable: true },
    }
}

/// What a bind group layout entry binds. Nothing when the entry names no
/// kind of binding, or more than one, which is not valid.
pub fn binding_type(entry: &wit::GpuBindGroupLayoutEntry) -> Option<wgpu::BindingType> {
    let kinds = [
        entry.buffer.is_some(),
        entry.sampler.is_some(),
        entry.texture.is_some(),
        entry.storage_texture.is_some(),
    ];
    if kinds.iter().filter(|given| **given).count() != 1 {
        return None;
    }
    if let Some(buffer) = &entry.buffer {
        return Some(wgpu::BindingType::Buffer {
            ty: match buffer.type_ {
                Some(wit::GpuBufferBindingType::Storage) => {
                    wgpu::BufferBindingType::Storage { read_only: false }
                }
                Some(wit::GpuBufferBindingType::ReadOnlyStorage) => {
                    wgpu::BufferBindingType::Storage { read_only: true }
                }
                Some(wit::GpuBufferBindingType::Uniform) | None => wgpu::BufferBindingType::Uniform,
            },
            has_dynamic_offset: buffer.has_dynamic_offset.unwrap_or(false),
            min_binding_size: buffer.min_binding_size.and_then(NonZeroU64::new),
        });
    }
    if let Some(sampler) = &entry.sampler {
        return Some(wgpu::BindingType::Sampler(match sampler.type_ {
            Some(wit::GpuSamplerBindingType::NonFiltering) => {
                wgpu::SamplerBindingType::NonFiltering
            }
            Some(wit::GpuSamplerBindingType::Comparison) => wgpu::SamplerBindingType::Comparison,
            Some(wit::GpuSamplerBindingType::Filtering) | None => {
                wgpu::SamplerBindingType::Filtering
            }
        }));
    }
    if let Some(texture) = &entry.texture {
        return Some(wgpu::BindingType::Texture {
            sample_type: sample_type(texture.sample_type),
            view_dimension: texture
                .view_dimension
                .map_or(wgpu::TextureViewDimension::D2, view_dimension),
            multisampled: texture.multisampled.unwrap_or(false),
        });
    }
    let storage = entry.storage_texture.as_ref()?;
    Some(wgpu::BindingType::StorageTexture {
        access: match storage.access {
            Some(wit::GpuStorageTextureAccess::ReadOnly) => wgpu::StorageTextureAccess::ReadOnly,
            Some(wit::GpuStorageTextureAccess::ReadWrite) => wgpu::StorageTextureAccess::ReadWrite,
            Some(wit::GpuStorageTextureAccess::WriteOnly) | None => {
                wgpu::StorageTextureAccess::WriteOnly
            }
        },
        format: texture_format(storage.format),
        view_dimension: storage
            .view_dimension
            .map_or(wgpu::TextureViewDimension::D2, view_dimension),
    })
}

fn blend_factor(
    factor: Option<wit::GpuBlendFactor>,
    default: wgpu::BlendFactor,
) -> wgpu::BlendFactor {
    use wgpu::BlendFactor as B;
    use wit::GpuBlendFactor as W;
    let Some(factor) = factor else { return default };
    match factor {
        W::Zero => B::Zero,
        W::One => B::One,
        W::Src => B::Src,
        W::OneMinusSrc => B::OneMinusSrc,
        W::SrcAlpha => B::SrcAlpha,
        W::OneMinusSrcAlpha => B::OneMinusSrcAlpha,
        W::Dst => B::Dst,
        W::OneMinusDst => B::OneMinusDst,
        W::DstAlpha => B::DstAlpha,
        W::OneMinusDstAlpha => B::OneMinusDstAlpha,
        W::SrcAlphaSaturated => B::SrcAlphaSaturated,
        W::Constant => B::Constant,
        W::OneMinusConstant => B::OneMinusConstant,
        W::Src1 => B::Src1,
        W::OneMinusSrc1 => B::OneMinusSrc1,
        W::Src1Alpha => B::Src1Alpha,
        W::OneMinusSrc1Alpha => B::OneMinusSrc1Alpha,
    }
}

fn blend_component(component: wit::GpuBlendComponent) -> wgpu::BlendComponent {
    use wgpu::BlendOperation as O;
    use wit::GpuBlendOperation as W;
    wgpu::BlendComponent {
        src_factor: blend_factor(component.src_factor, wgpu::BlendFactor::One),
        dst_factor: blend_factor(component.dst_factor, wgpu::BlendFactor::Zero),
        operation: match component.operation {
            Some(W::Subtract) => O::Subtract,
            Some(W::ReverseSubtract) => O::ReverseSubtract,
            Some(W::Min) => O::Min,
            Some(W::Max) => O::Max,
            Some(W::Add) | None => O::Add,
        },
    }
}

pub fn color_target(target: &wit::GpuColorTargetState) -> wgpu::ColorTargetState {
    wgpu::ColorTargetState {
        format: texture_format(target.format),
        blend: target.blend.map(|blend| wgpu::BlendState {
            color: blend_component(blend.color),
            alpha: blend_component(blend.alpha),
        }),
        write_mask: color_writes(target.write_mask),
    }
}

pub fn index_format(format: wit::GpuIndexFormat) -> wgpu::IndexFormat {
    match format {
        wit::GpuIndexFormat::Uint16 => wgpu::IndexFormat::Uint16,
        wit::GpuIndexFormat::Uint32 => wgpu::IndexFormat::Uint32,
    }
}

pub fn primitive(state: Option<wit::GpuPrimitiveState>) -> wgpu::PrimitiveState {
    use wgpu::PrimitiveTopology as T;
    use wit::GpuPrimitiveTopology as W;
    let Some(state) = state else {
        return wgpu::PrimitiveState::default();
    };
    wgpu::PrimitiveState {
        topology: match state.topology {
            Some(W::PointList) => T::PointList,
            Some(W::LineList) => T::LineList,
            Some(W::LineStrip) => T::LineStrip,
            Some(W::TriangleStrip) => T::TriangleStrip,
            Some(W::TriangleList) | None => T::TriangleList,
        },
        strip_index_format: state.strip_index_format.map(index_format),
        front_face: match state.front_face {
            Some(wit::GpuFrontFace::Cw) => wgpu::FrontFace::Cw,
            Some(wit::GpuFrontFace::Ccw) | None => wgpu::FrontFace::Ccw,
        },
        cull_mode: match state.cull_mode {
            Some(wit::GpuCullMode::Front) => Some(wgpu::Face::Front),
            Some(wit::GpuCullMode::Back) => Some(wgpu::Face::Back),
            Some(wit::GpuCullMode::None) | None => None,
        },
        unclipped_depth: state.unclipped_depth.unwrap_or(false),
        polygon_mode: wgpu::PolygonMode::Fill,
        conservative: false,
    }
}

fn stencil_face(face: Option<wit::GpuStencilFaceState>) -> wgpu::StencilFaceState {
    use wgpu::StencilOperation as O;
    use wit::GpuStencilOperation as W;
    let operation = |operation: Option<W>| match operation {
        Some(W::Zero) => O::Zero,
        Some(W::Replace) => O::Replace,
        Some(W::Invert) => O::Invert,
        Some(W::IncrementClamp) => O::IncrementClamp,
        Some(W::DecrementClamp) => O::DecrementClamp,
        Some(W::IncrementWrap) => O::IncrementWrap,
        Some(W::DecrementWrap) => O::DecrementWrap,
        Some(W::Keep) | None => O::Keep,
    };
    let Some(face) = face else {
        return wgpu::StencilFaceState::IGNORE;
    };
    wgpu::StencilFaceState {
        compare: face.compare.map_or(wgpu::CompareFunction::Always, compare),
        fail_op: operation(face.fail_op),
        depth_fail_op: operation(face.depth_fail_op),
        pass_op: operation(face.pass_op),
    }
}

pub fn depth_stencil(state: wit::GpuDepthStencilState) -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: texture_format(state.format),
        depth_write_enabled: state.depth_write_enabled,
        depth_compare: state.depth_compare.map(compare),
        stencil: wgpu::StencilState {
            front: stencil_face(state.stencil_front),
            back: stencil_face(state.stencil_back),
            read_mask: state.stencil_read_mask.unwrap_or(u32::MAX),
            write_mask: state.stencil_write_mask.unwrap_or(u32::MAX),
        },
        bias: wgpu::DepthBiasState {
            constant: state.depth_bias.unwrap_or(0),
            slope_scale: state.depth_bias_slope_scale.unwrap_or(0.0),
            clamp: state.depth_bias_clamp.unwrap_or(0.0),
        },
    }
}

pub fn multisample(state: Option<wit::GpuMultisampleState>) -> wgpu::MultisampleState {
    let Some(state) = state else {
        return wgpu::MultisampleState::default();
    };
    wgpu::MultisampleState {
        count: state.count.unwrap_or(1),
        mask: u64::from(state.mask.unwrap_or(u32::MAX)),
        alpha_to_coverage_enabled: state.alpha_to_coverage_enabled.unwrap_or(false),
    }
}

pub fn load<V>(operation: wit::GpuLoadOp, clear: V) -> wgpu::LoadOp<V> {
    match operation {
        wit::GpuLoadOp::Load => wgpu::LoadOp::Load,
        wit::GpuLoadOp::Clear => wgpu::LoadOp::Clear(clear),
    }
}

pub fn store(operation: wit::GpuStoreOp) -> wgpu::StoreOp {
    match operation {
        wit::GpuStoreOp::Store => wgpu::StoreOp::Store,
        wit::GpuStoreOp::Discard => wgpu::StoreOp::Discard,
    }
}

pub fn texel_layout(
    offset: Option<u64>,
    bytes_per_row: Option<u32>,
    rows_per_image: Option<u32>,
) -> wgpu::TexelCopyBufferLayout {
    wgpu::TexelCopyBufferLayout {
        offset: offset.unwrap_or(0),
        bytes_per_row,
        rows_per_image,
    }
}

/// Roughly how many bytes of GPU memory a texture takes: its texels at the
/// format's size, with a third more when it has smaller levels.
pub fn texture_bytes(descriptor: &wgpu::TextureDescriptor<'_>) -> u64 {
    let size = descriptor.size;
    let texel = u64::from(
        descriptor
            .format
            .block_copy_size(None)
            // A format with no one size per block, depth and stencil
            // together, is counted as its largest.
            .unwrap_or(8),
    );
    let (block_width, block_height) = descriptor.format.block_dimensions();
    let blocks = u64::from(size.width.div_ceil(block_width))
        * u64::from(size.height.div_ceil(block_height))
        * u64::from(size.depth_or_array_layers);
    let base = blocks
        .saturating_mul(texel)
        .saturating_mul(u64::from(descriptor.sample_count.max(1)));
    if descriptor.mip_level_count > 1 {
        base.saturating_add(base / 3)
    } else {
        base
    }
}
