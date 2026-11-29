//! The render thread: stands in for the Visualization Host. It draws into
//! textures it creates on the shared device and hands finished frames to the
//! UI thread.
//!
//! Textures circulate. A frame is drawn into a texture from a small pool and
//! given to the UI thread, which shows it and returns the texture it replaced.
//! The render thread never draws into a texture the UI may still be sampling.
//! If no texture is free because the UI has fallen behind, the frame is skipped.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use slint::wgpu_30::wgpu;

/// Textures in circulation: one on screen, one in flight, one being drawn.
const POOL_SIZE: usize = 3;
/// The label of every texture this thread creates.
pub const FRAME_LABEL: &str = "visualization frame";
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);

pub enum Command {
    /// The visualization area changed to this size in physical pixels.
    Resize(u32, u32),
    /// The UI no longer shows this texture.
    Recycle(wgpu::Texture),
    Stop,
}

/// A finished frame.
#[derive(Clone)]
pub struct Frame {
    pub texture: wgpu::Texture,
    /// The colour the whole texture was cleared to, as 8-bit RGB.
    pub color: [u8; 3],
}

impl Frame {
    pub fn size(&self) -> (u32, u32) {
        (self.texture.width(), self.texture.height())
    }
}

pub fn spawn(
    device: wgpu::Device,
    queue: wgpu::Queue,
    inbox: Receiver<Command>,
    present: impl Fn(Frame) + Send + 'static,
) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name("render".into())
        .spawn(move || run(device, queue, inbox, present))
        .expect("the render thread starts")
}

fn run(
    device: wgpu::Device,
    queue: wgpu::Queue,
    inbox: Receiver<Command>,
    present: impl Fn(Frame),
) {
    let mut size: Option<(u32, u32)> = None;
    let mut free: Vec<wgpu::Texture> = Vec::new();
    let mut frame_number: u64 = 0;

    loop {
        let frame_start = Instant::now();

        loop {
            match inbox.try_recv() {
                Ok(Command::Resize(width, height)) => {
                    // Textures of the old size are dropped here and, for those
                    // the UI still holds, when they come back.
                    size = Some((width, height));
                    free = (0..POOL_SIZE)
                        .map(|_| create_texture(&device, width, height))
                        .collect();
                }
                Ok(Command::Recycle(texture)) => {
                    if size == Some((texture.width(), texture.height())) {
                        free.push(texture);
                    }
                }
                Ok(Command::Stop) | Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => break,
            }
        }

        if let Some(texture) = free.pop() {
            let color = color_of(frame_number);
            draw(&device, &queue, &texture, color);
            present(Frame { texture, color });
            frame_number += 1;
        }

        std::thread::sleep(FRAME_INTERVAL.saturating_sub(frame_start.elapsed()));
    }
}

fn create_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(FRAME_LABEL),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        // Slint imports only Rgba8Unorm and Rgba8UnormSrgb, and requires both usages.
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

/// A colour that changes every frame, so that motion is visible and a
/// screenshot can be matched to the frame it shows.
fn color_of(frame_number: u64) -> [u8; 3] {
    let phase = (frame_number % 240) as f32 / 240.0 * std::f32::consts::TAU;
    let channel = |offset: f32| ((phase + offset).sin() * 0.5 + 0.5) * 255.0;
    [
        channel(0.0).round() as u8,
        channel(std::f32::consts::TAU / 3.0).round() as u8,
        channel(2.0 * std::f32::consts::TAU / 3.0).round() as u8,
    ]
}

fn draw(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture, color: [u8; 3]) {
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("visualization frame"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: f64::from(color[0]) / 255.0,
                        g: f64::from(color[1]) / 255.0,
                        b: f64::from(color[2]) / 255.0,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
    }
    // Submitted before the frame is handed over, and on the queue Slint uses,
    // so the drawing is complete before Slint's own commands sample the texture.
    queue.submit([encoder.finish()]);
}
