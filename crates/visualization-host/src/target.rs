//! The textures visualizers draw into, and their way to the screen.
//!
//! A texture cannot be drawn into while the user interface may be showing
//! it. So frames go round: the visualization thread draws into a texture
//! from a small pool and hands it over; the user interface shows it and
//! hands back the one it replaces. When the user interface falls behind,
//! there is no free texture, and frames are skipped instead of queued.

/// The format of the textures visualizers draw into, and of `surface-info`.
///
/// 8-bit RGBA without the sRGB transfer applied by the GPU: a plugin writes
/// colours as they are to be shown, as on a WebGPU canvas of the format a
/// browser prefers. It is one of the two formats Slint imports, and the one
/// the shared-texture prototype was run with.
pub const TARGET_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The same format, in the plugin interface's terms.
pub const TARGET_FORMAT_FOR_PLUGINS: crate::bindings::gpu::GpuTextureFormat =
    crate::bindings::gpu::GpuTextureFormat::Rgba8unorm;

/// How many textures there are for one surface size: one on screen, one
/// being drawn, one in between.
pub const POOL_SIZE: usize = 3;

/// The area visualizations are shown in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceSize {
    /// In physical pixels.
    pub width: u32,
    pub height: u32,
    /// Physical pixels per logical pixel.
    pub scale: f32,
}

/// A finished frame on its way to the screen.
#[derive(Debug)]
pub struct Frame {
    pub texture: wgpu::Texture,
    pub width: u32,
    pub height: u32,
}

/// The textures for one surface size.
pub struct TargetPool {
    device: wgpu::Device,
    width: u32,
    height: u32,
    free: Vec<wgpu::Texture>,
    created: usize,
}

impl TargetPool {
    pub fn new(device: wgpu::Device, width: u32, height: u32) -> Self {
        Self {
            device,
            width: width.max(1),
            height: height.max(1),
            free: Vec::new(),
            created: 0,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// How many textures the pool has made.
    pub fn created(&self) -> usize {
        self.created
    }

    /// A texture nobody is using, if there is one. Textures are made as
    /// they are first needed, up to [`POOL_SIZE`].
    pub fn acquire(&mut self) -> Option<wgpu::Texture> {
        if let Some(texture) = self.free.pop() {
            return Some(texture);
        }
        if self.created == POOL_SIZE {
            return None;
        }
        self.created += 1;
        Some(self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("visualization target"),
            size: wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TARGET_FORMAT,
            // Drawn into here, sampled by the user interface, and copied
            // from when a frame is read back.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        }))
    }

    /// Takes a texture back. One of another size, from before a resize, is
    /// let go of.
    pub fn give_back(&mut self, texture: wgpu::Texture) {
        if (texture.width(), texture.height()) == (self.width, self.height) {
            self.free.push(texture);
        }
    }
}
