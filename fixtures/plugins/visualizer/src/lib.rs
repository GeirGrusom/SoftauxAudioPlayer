//! Fixture visualizer plugin.
//!
//! Its behaviour is defined by `softaux_fixture_model::visualizer`, which
//! the tests use to work out the pixels it must produce.
//!
//! Parameter 0 is the brightness, a number. Parameter 1 is the mode, a
//! choice: what the plugin does in `frame`.

use std::cell::RefCell;

use bindings::exports::softaux::plugin::visualizer::{AudioFrame, FrameInfo, Guest, SurfaceInfo};
use bindings::softaux::plugin::gpu::{
    GpuBindGroup, GpuBindGroupDescriptor, GpuBindGroupEntry, GpuBindingResource, GpuBuffer,
    GpuBufferDescriptor, GpuBufferUsage, GpuColor, GpuColorTargetState, GpuDevice, GpuExtent3D,
    GpuFragmentState, GpuLayoutMode, GpuLoadOp, GpuQueue, GpuRenderPassColorAttachment,
    GpuRenderPassDescriptor, GpuRenderPipeline, GpuRenderPipelineDescriptor,
    GpuShaderModuleDescriptor, GpuStoreOp, GpuTexture, GpuTextureDescriptor, GpuTextureFormat,
    GpuTextureUsage, GpuTextureView, GpuVertexState,
};
use bindings::softaux::plugin::types::{ParamValue, PluginError, TrackInfo};
use softaux_fixture_model::visualizer::{
    GREEDY_TEXTURE_SIDE, Mode, PARAM_BRIGHTNESS, PARAM_MODE, SLOW_STEPS, alpha_after, color,
};

/// One triangle that covers the target, filled with the colour in the
/// uniform buffer.
const SHADER: &str = r"
struct Uniforms { color: vec4<f32> }
@group(0) @binding(0) var<uniform> uniforms: Uniforms;

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    var corners = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0, 1.0),
        vec2<f32>(3.0, 1.0),
    );
    return vec4<f32>(corners[index], 0.0, 1.0);
}

@fragment
fn fragment() -> @location(0) vec4<f32> {
    return uniforms.color;
}
";

struct State {
    device: GpuDevice,
    queue: GpuQueue,
    pipeline: GpuRenderPipeline,
    uniforms: GpuBuffer,
    bind_group: GpuBindGroup,
    brightness: f32,
    mode: Mode,
    /// What a greedy frame has created and kept.
    hoard: Vec<GpuTexture>,
    track_changes: u32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn shader_module(device: &GpuDevice) -> bindings::softaux::plugin::gpu::GpuShaderModule {
    device.create_shader_module(&GpuShaderModuleDescriptor {
        code: SHADER.to_owned(),
        label: Some("fixture shader".to_owned()),
    })
}

fn pipeline(device: &GpuDevice, format: GpuTextureFormat) -> GpuRenderPipeline {
    let module = shader_module(device);
    device.create_render_pipeline(GpuRenderPipelineDescriptor {
        vertex: GpuVertexState {
            buffers: None,
            module: &module,
            entry_point: Some("vertex".to_owned()),
            constants: None,
        },
        primitive: None,
        depth_stencil: None,
        multisample: None,
        fragment: Some(GpuFragmentState {
            targets: vec![Some(GpuColorTargetState {
                format,
                blend: None,
                write_mask: None,
            })],
            module: &module,
            entry_point: Some("fragment".to_owned()),
            constants: None,
        }),
        layout: GpuLayoutMode::Auto,
        label: Some("fixture pipeline".to_owned()),
    })
}

/// The uniform buffer bound as the pipeline's shader expects it.
fn bind_group(
    device: &GpuDevice,
    pipeline: &GpuRenderPipeline,
    uniforms: &GpuBuffer,
) -> GpuBindGroup {
    let layout = pipeline.get_bind_group_layout(0);
    device.create_bind_group(&GpuBindGroupDescriptor {
        layout: &layout,
        entries: vec![GpuBindGroupEntry {
            binding: 0,
            resource: GpuBindingResource::GpuBuffer(uniforms),
        }],
        label: None,
    })
}

fn apply(state: &mut State, param: u32, value: &ParamValue) {
    match (param, value) {
        (PARAM_BRIGHTNESS, ParamValue::Number(brightness)) => state.brightness = *brightness,
        (PARAM_MODE, ParamValue::Choice(choice)) => state.mode = Mode::from_choice(*choice),
        _ => {}
    }
}

struct Plugin;

impl Guest for Plugin {
    fn init(
        device: GpuDevice,
        surface: SurfaceInfo,
        params: Vec<ParamValue>,
    ) -> Result<(), PluginError> {
        let queue = device.queue();
        let pipeline = pipeline(&device, surface.format);
        let uniforms = device.create_buffer(&GpuBufferDescriptor {
            size: 16,
            usage: GpuBufferUsage::UNIFORM | GpuBufferUsage::COPY_DST,
            label: Some("fixture colour".to_owned()),
        });
        let bind_group = bind_group(&device, &pipeline, &uniforms);
        let mut state = State {
            device,
            queue,
            pipeline,
            uniforms,
            bind_group,
            brightness: 1.0,
            mode: Mode::Good,
            hoard: Vec::new(),
            track_changes: 0,
        };
        for (param, value) in params.iter().enumerate() {
            apply(&mut state, param as u32, value);
        }
        STATE.set(Some(state));
        Ok(())
    }

    fn resize(surface: SurfaceInfo) -> Result<(), PluginError> {
        STATE.with_borrow_mut(|state| {
            let state = state
                .as_mut()
                .ok_or_else(|| PluginError::Failed("not initialized".into()))?;
            // The target may have another format now. A bind group made
            // for the old pipeline does not fit the new one.
            state.pipeline = pipeline(&state.device, surface.format);
            state.bind_group = bind_group(&state.device, &state.pipeline, &state.uniforms);
            Ok(())
        })
    }

    fn track_changed(_track: TrackInfo) {
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.track_changes += 1;
            }
        });
    }

    fn set_param(param: u32, value: ParamValue) {
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                apply(state, param, &value);
            }
        });
    }

    fn frame(_info: FrameInfo, audio: AudioFrame, target: &GpuTextureView) {
        STATE.with_borrow_mut(|state| {
            let Some(state) = state else { return };
            match state.mode {
                Mode::Good => {}
                Mode::LateShader => drop(shader_module(&state.device)),
                // A bind group that binds nothing where the layout has a
                // uniform buffer.
                Mode::InvalidCall => {
                    let layout = state.pipeline.get_bind_group_layout(0);
                    drop(state.device.create_bind_group(&GpuBindGroupDescriptor {
                        layout: &layout,
                        entries: Vec::new(),
                        label: None,
                    }));
                }
                Mode::Trap => std::process::abort(),
                Mode::Hang => loop {
                    std::hint::spin_loop();
                },
                Mode::Greedy => {
                    state
                        .hoard
                        .push(state.device.create_texture(&GpuTextureDescriptor {
                            size: GpuExtent3D {
                                width: GREEDY_TEXTURE_SIDE,
                                height: Some(GREEDY_TEXTURE_SIDE),
                                depth_or_array_layers: None,
                            },
                            mip_level_count: None,
                            sample_count: None,
                            dimension: None,
                            format: GpuTextureFormat::Rgba8unorm,
                            usage: GpuTextureUsage::TEXTURE_BINDING,
                            view_formats: None,
                            texture_binding_view_dimension: None,
                            label: None,
                        }))
                }
                Mode::Slow => {
                    let mut work = 0u64;
                    for step in 0..SLOW_STEPS {
                        work = std::hint::black_box(work.wrapping_add(step));
                    }
                }
            }

            let first = |values: &[f32]| values.first().copied().unwrap_or(0.0);
            let mut colour = color(
                first(&audio.peak),
                first(&audio.rms),
                first(&audio.bands),
                state.brightness,
            );
            colour[3] = alpha_after(state.track_changes);
            let bytes: Vec<u8> = colour
                .iter()
                .flat_map(|channel| channel.to_le_bytes())
                .collect();
            // The fixture has no use for the error: a write that is refused
            // shows in the pixels.
            let _ = state
                .queue
                .write_buffer_with_copy(&state.uniforms, 0, &bytes, None, None);

            let encoder = state.device.create_command_encoder(None);
            let pass = encoder.begin_render_pass(&GpuRenderPassDescriptor {
                color_attachments: vec![Some(GpuRenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    clear_value: Some(GpuColor {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0,
                    }),
                    load_op: GpuLoadOp::Clear,
                    store_op: GpuStoreOp::Store,
                })],
                depth_stencil_attachment: None,
                max_draw_count: None,
                label: None,
            });
            pass.set_pipeline(&state.pipeline);
            let _ = pass.set_bind_group(0, Some(&state.bind_group), None, None, None);
            pass.draw(3, None, None, None);
            pass.end();
            let commands = encoder.finish(None);
            state.queue.submit(&[&commands]);
        });
    }
}

/// The bindings `wit-bindgen` generates for this plugin's world.
mod bindings {
    #![allow(
        unsafe_code,
        clippy::undocumented_unsafe_blocks,
        clippy::missing_safety_doc,
        reason = "generated code that crosses the component boundary, where values are passed as raw pointers and lengths"
    )]

    wit_bindgen::generate!({
    path: "../../../wit",
    world: "visualizer-plugin",
    });

    use super::Plugin;

    export!(Plugin);
}
