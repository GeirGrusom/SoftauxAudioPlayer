# Prototype: Slint showing a texture rendered on a shared wgpu device (SOFT-4)

**Outcome: zero-copy stands.** Slint 1.19.1 draws with a wgpu 30 device that
the application creates, and shows a texture that another thread renders on
that same device, without copying pixels. It works on Wayland and X11 with
Vulkan. The copy-each-frame fallback in "UI Shell Design" is not needed.

Five things turned up that the design documents do not say yet. They are listed
under [Findings](#findings).

## The question

"UI Shell Design" and "Visualization Pipeline" assume that the UI Shell and the
Visualization Host share one `wgpu` device, and that Slint can show a texture
the host rendered into as an image, with correct behaviour when the area is
resized. The Slint facts behind that were written from memory. This prototype
checks them against the pinned versions.

## What was built

One program, in `src/`:

| Part | Stands in for | What it does |
| --- | --- | --- |
| `main.rs` | UI Shell | Creates the wgpu instance, adapter, device and queue; gives them to Slint; shows an image element that fills a resizable area; reports the area's size in physical pixels when it changes |
| `renderer.rs` | Visualization Host | A thread that draws a new colour every frame into a texture on the shared device and hands the frame to the UI thread |
| `self_test.rs` | A person watching | Drives the window through the checks below and prints a report |

Textures circulate between the two threads. The render thread draws into a
texture from a pool of three and hands it over; the UI thread shows it and
gives back the texture it replaced. The render thread therefore never draws
into a texture Slint may still be sampling, and when the UI falls behind,
frames are skipped instead of queued.

## Results

Run on an NVIDIA GeForce RTX 4070 SUPER with the proprietary driver, Vulkan,
KDE Plasma on Wayland at a display scale of 1.7. The X11 run used the same
session through XWayland.

| Check | Wayland | X11 |
| --- | --- | --- |
| Frames from the render thread are shown at display rate | 59.8 per second | 60.0 per second |
| After a resize the texture on screen has the size of the area | 100 of 100 resizes; slowest 20 ms | 100 of 100 resizes; slowest 30 ms |
| A screenshot shows the colour drawn into the texture on screen | 10 of 10 | 10 of 10 |
| Visualization textures hold the same GPU memory after the hundredth resize as after the first | 3 textures, 6 021 120 bytes both times | 3 textures, 6 022 128 bytes both times |

The screenshot check is what shows that the pixels on screen are the ones the
render thread drew: Slint's own window snapshot is compared, in the middle of
the area, with the colour of the frame currently set as the image.

### Against the story's criteria

| Criterion (SOFT-4) | Status |
| --- | --- |
| A Slint window shows a texture another thread renders with wgpu on the same device, animated at display rate | Met, with the note on pacing below |
| Works on Wayland and X11 with Vulkan | Met; X11 was XWayland, not a native X server |
| After a resize the displayed texture has the new size and shows the frame rendered for that size | Met |
| GPU memory returns to the same level after a hundred resizes | Met for the visualization textures. Total GPU memory grew by about 4 KB, in Slint's own buffers (finding 4) |
| Compatible Slint and wgpu versions recorded | Slint 1.19.1 with features `renderer-femtovg-wgpu` and `unstable-wgpu-30`; wgpu 30.0.2 |
| Outcome written up | This file |

## Findings

### 1. The application creates the device and hands it to Slint

Slint accepts a ready-made instance, adapter, device and queue
(`WGPUConfiguration::Manual`). That is the right way round for the player:
the application owns the device and decides its limits and features, and both
Slint and the Visualization Host receive it. The alternative, letting Slint
create the device and asking for it in a rendering callback, would make the
Visualization Host wait for the first frame of the UI.

### 2. The render target must be 8-bit RGBA

Slint imports a texture only if its format is `Rgba8Unorm` or
`Rgba8UnormSrgb` and its usage includes both `RENDER_ATTACHMENT` and
`TEXTURE_BINDING`. So the host-owned target that visualizers draw into, and
the `format` in the visualizer contract's `surface-info`, is one of those two.
BGRA and high dynamic range formats are not available by this route. Which of
the two (linear or sRGB) is a decision for the Visualization Host; the
placeholder `gpu.wit` lists more formats than can actually occur.

### 3. A texture hand-over protocol is needed, and three textures are enough

A texture cannot be drawn into while Slint may sample it, and Slint samples
whenever it repaints, which the render thread does not control. The circulating
pool described above solves this and was stable through the whole run. It also
makes resizing simple: on a new size the pool is replaced, and textures of the
old size are dropped as they come back. "Visualization Pipeline" speaks of one
host-owned render target; it needs to become a small set.

Right after a resize a texture of the previous size is still alive for a
moment, until the UI has replaced it. GPU memory therefore peaks at four
textures across a resize, not three. This matters for the per-plugin GPU
memory budget.

### 4. Slint's wgpu renderer keeps a small buffer per window size

After a hundred resizes the allocator held 68 buffers labelled "Vertex
Uniform Buffer for Viewport" where it had held 3, about 64 bytes each: one
for roughly every distinct window size seen. They were not released during
the run. At 4 KB per hundred sizes it is harmless in practice, but it is
growth in GPU memory that is not ours and that a long session of window
dragging would accumulate. Worth reporting to Slint; nothing to do in the
player.

### 5. Fractional display scales make sizes approximate

The test machine runs at a scale of 1.7. Two consequences:

- A window size requested in physical pixels comes back up to two pixels
  different, because the compositor sizes windows in logical pixels.
- The area's size in physical pixels is its logical size times the scale,
  rounded. That can differ by a pixel from the device pixels the image
  actually covers, in which case Slint resamples the texture slightly. It is
  invisible for a full-area colour and may soften fine detail in a real
  visualization. "UI Shell Design" says the shell reports "the size of the
  area in physical pixels"; getting that exact at fractional scales needs
  attention in the visualization view story (SOFT-33).

## Notes

- **Pacing.** The render thread uses a 16.7 ms timer, so "display rate" here
  means 60 frames per second were rendered, delivered and shown. Pacing to the
  display's actual refresh is the Visualization Host's job (SOFT-29).
- **Redraws.** Setting the image property is what makes Slint repaint. No
  separate redraw request was needed.
- **Resize latency.** The new size reached the screen within 30 ms of the
  window changing, which is two frames.
- **Ordering.** The render thread submits its commands before it hands a frame
  over, on the queue Slint also uses, so the drawing is complete before
  Slint's commands sample the texture. No explicit synchronization was needed.

## What this does not cover

- Windows and macOS, and the Direct3D and Metal back ends. The player is built
  for Linux first; the same check has to be run when those platforms come.
- A native X server, and GPUs and drivers other than the one above. Intel and
  AMD with Mesa are the obvious ones to try.
- Draw calls made by a plugin through the Component Model. The render thread
  here is native code. What is established is the part that was in doubt:
  sharing the device and showing the texture.
- A visualizer that is slow, or a UI that is slow. Frame skipping exists but
  was not exercised.
- A separate window and full screen for the visualization.

## Proposed changes to the design documents

| Document | Change |
| --- | --- |
| UI Shell Design, "Showing the visualization" | The prototype is done and zero-copy stands. The application creates the device and passes it to Slint. The image is an imported texture from a circulating pool, not a single texture |
| Visualization Pipeline | The render target is a pool of three textures per size, in `Rgba8Unorm` or `Rgba8UnormSrgb`. Across a resize four textures exist briefly; the GPU memory budget must allow for it |
| Plugin SDK Design, visualizer contract | `surface-info.format` can only be one of the two 8-bit RGBA formats |

## Reproducing

```sh
cargo run --release                                      # watch it
cargo run --release -- --self-test                       # Wayland
env -u WAYLAND_DISPLAY cargo run --release -- --self-test    # X11
```

The self-test opens a window for about fifteen seconds, resizes it a hundred
times, prints the table above and exits with a non-zero status if a check
fails.
