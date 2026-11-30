//! Measures whether the memory this process holds grows when frames are
//! drawn and submitted with `wgpu` alone: no plugin, none of the host.
//!
//! ```text
//! cargo run -p softaux-visualization-host --example submit_memory
//! ```
//!
//! Each round clears a small texture ten thousand times, each time in a
//! pass of its own that is submitted and waited for, and prints by how much
//! the memory held has grown.
//!
//! Why it is here: the three-hour run of SOFT-37 found the player's memory
//! growing by about half a mebibyte a minute while a visualizer draws, and
//! not otherwise. The growth was followed down to this loop. With wgpu
//! 30.0.2 on an NVIDIA GeForce RTX 4070 SUPER (driver 620.70, Vulkan) it
//! measured between one and three mebibytes for ten thousand frames, round
//! after round. Whether it is wgpu or the driver is not known: run this on
//! another driver to find out.

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("the memory held is read from /proc, on Linux");
}

#[cfg(target_os = "linux")]
fn main() {
    /// Memory this process holds, in bytes.
    fn resident_bytes() -> u64 {
        let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
        let pages: u64 = statm
            .split_whitespace()
            .nth(1)
            .and_then(|pages| pages.parse().ok())
            .unwrap_or(0);
        pages * 4096
    }

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let Ok(adapter) =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        eprintln!("there is no GPU to measure with");
        return;
    };
    let info = adapter.get_info();
    println!("{} ({}, {:?})", info.name, info.driver_info, info.backend);
    let Ok((device, queue)) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
    else {
        eprintln!("the GPU gave no device");
        return;
    };
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });

    for round in 1..=8 {
        let before = resident_bytes();
        for _ in 0..10_000 {
            let view = target.create_view(&wgpu::TextureViewDescriptor::default());
            let mut encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::GREEN),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            }));
            queue.submit([encoder.finish()]);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
        let grown = resident_bytes() as i64 - before as i64;
        println!("round {round}: {:+} KiB for 10000 frames", grown / 1024);
    }
}
