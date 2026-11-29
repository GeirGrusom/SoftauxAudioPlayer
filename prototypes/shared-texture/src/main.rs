//! Prototype: Slint showing a texture that another thread renders with wgpu on
//! the device Slint itself draws with. See ../README.md.
//!
//! Usage: prototype-shared-texture [--self-test]
//!
//! Without arguments it opens a window and animates until closed. With
//! `--self-test` it drives itself through the checks in the README, prints a
//! report and exits with a non-zero status if a check fails.

mod renderer;
mod self_test;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;

use slint::wgpu_30::{WGPUConfiguration, wgpu};

slint::slint! {
    #[edition = "1.19"]
    export component Prototype inherits Window {
        title: "Shared wgpu texture prototype";
        preferred-width: 800px;
        preferred-height: 600px;
        background: #202020;

        in property <image> frame;
        in property <string> status;
        // Size of the visualization area in logical pixels.
        callback area-resized(length, length);

        VerticalLayout {
            padding: 8px;
            spacing: 8px;
            Text {
                text: root.status;
                color: white;
            }
            area := Rectangle {
                vertical-stretch: 1;
                init => { root.area-resized(self.width, self.height); }
                changed width => { root.area-resized(self.width, self.height); }
                changed height => { root.area-resized(self.width, self.height); }
                Image {
                    width: 100%;
                    height: 100%;
                    source: root.frame;
                    image-fit: fill;
                }
            }
        }
    }
}

/// What the UI thread knows about the visualization area and what it shows.
#[derive(Default)]
pub struct Shown {
    /// Size of the area in physical pixels, as last reported to the renderer.
    pub area: (u32, u32),
    /// The texture currently set as the image, with what was drawn into it.
    pub frame: Option<renderer::Frame>,
    /// Frames put on screen since start.
    pub frames_shown: u64,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let self_test = std::env::args().any(|argument| argument == "--self-test");

    // The application creates the device. Slint and the render thread share it.
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("shared device"),
        ..Default::default()
    }))?;
    let adapter_info = adapter.get_info();

    slint::BackendSelector::new()
        .require_wgpu_30(WGPUConfiguration::Manual {
            instance: instance.clone(),
            adapter,
            device: device.clone(),
            queue: queue.clone(),
        })
        .select()?;

    let app = Prototype::new()?;
    let shown = Rc::new(RefCell::new(Shown::default()));

    let (to_renderer, renderer_inbox) = mpsc::channel();

    // The render thread hands each finished frame to the UI thread, which
    // shows it and gives the texture it replaces back to the render thread.
    let present = {
        let app = app.as_weak();
        let to_renderer = to_renderer.clone();
        move |frame: renderer::Frame| {
            let app = app.clone();
            let to_renderer = to_renderer.clone();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(app) = app.upgrade() else { return };
                SHOWN.with(|shown| {
                    let Some(shown) = shown.borrow().clone() else {
                        return;
                    };
                    let mut shown = shown.borrow_mut();
                    let image = slint::Image::try_from(frame.texture.clone())
                        .expect("the renderer creates textures Slint can import");
                    app.set_frame(image);
                    if let Some(previous) = shown.frame.replace(frame) {
                        let _ = to_renderer.send(renderer::Command::Recycle(previous.texture));
                    }
                    shown.frames_shown += 1;
                });
            });
        }
    };
    SHOWN.with(|slot| *slot.borrow_mut() = Some(shown.clone()));

    let render_thread = renderer::spawn(device.clone(), queue, renderer_inbox, present);

    {
        let app_weak = app.as_weak();
        let shown = shown.clone();
        let to_renderer = to_renderer.clone();
        app.on_area_resized(move |width, height| {
            let Some(app) = app_weak.upgrade() else {
                return;
            };
            let scale = app.window().scale_factor();
            let area = (
                (width * scale).round().max(1.0) as u32,
                (height * scale).round().max(1.0) as u32,
            );
            if shown.borrow().area != area {
                shown.borrow_mut().area = area;
                let _ = to_renderer.send(renderer::Command::Resize(area.0, area.1));
            }
        });
    }

    app.set_status(
        format!(
            "{} ({:?}), {}",
            adapter_info.name,
            adapter_info.backend,
            std::env::var("WAYLAND_DISPLAY")
                .ok()
                .filter(|value| !value.is_empty())
                .map_or("X11", |_| "Wayland"),
        )
        .into(),
    );

    let outcome = if self_test {
        Some(self_test::start(&app, shown.clone(), device, adapter_info))
    } else {
        None
    };

    app.run()?;

    let _ = to_renderer.send(renderer::Command::Stop);
    let _ = render_thread.join();

    match outcome {
        Some(outcome) if !outcome.borrow().passed() => std::process::exit(1),
        _ => Ok(()),
    }
}

thread_local! {
    /// The UI thread's state, reachable from closures posted to the event loop
    /// (which must be `Send` and so cannot capture an `Rc`).
    static SHOWN: RefCell<Option<Rc<RefCell<Shown>>>> = const { RefCell::new(None) };
}
