# Test fixture plugins

WebAssembly plugins that the player's own tests run against. They are built by
`crates/test-fixtures`, which hands them to tests as components and as plugin
packages. They are never shipped. Real plugins, including the decoders bundled
with the player, are developed in their own projects.

| Plugin | Kind | What it is for |
| --- | --- | --- |
| `gain` | DSP | A well-behaved effect: a gain parameter, 64 frames of latency, a 128 frame tail, sample-accurate parameter changes, and state that can be saved and restored |
| `faulty-dsp` | DSP | Passes audio through, or misbehaves in the way its mode parameter selects: trap, never return, grow memory, non-finite output, wrong block length, slower than real time |
| `extra-import` | DSP | Imports a WASI interface, which is outside its world. The player must refuse it |
| `host-calls` | DSP | Calls the host's log and asset functions and reports what it saw. Its package carries an asset |
| `pcm-decoder` | Decoder | Uncompressed audio in a made-up container (SXPCM) with tags, a picture, a known length and exact seeking |
| `tone-decoder` | Decoder | Synthesizes a tone at the output rate (SXTONE): no length, no seeking, several subsongs. Stands in for MIDI and tracker module players |
| `faulty-decoder` | Decoder | Decodes one second of a constant value, or misbehaves: open fails, error or trap or hang mid-track, malformed block, too many frames, slower than real time |
| `stretcher` | Stretcher | Changes the tempo by repeating frames or leaving them out, so that its output can be worked out exactly. Holds back as many frames as its parameter says. Leaves the pitch alone |
| `faulty-stretcher` | Stretcher | Passes audio through, or misbehaves: trap, never return, part of a frame, far too many frames, a position that goes backwards or lies beyond the input, non-finite output, slower than real time, an error |
| `stretcher-extra-import` | Stretcher | Imports a WASI interface, which is outside its world. The player must refuse it |

There is no visualizer fixture yet. It needs the GPU interface, which is a
placeholder until SOFT-27.

## Crates

- `model` defines the file formats and the output each fixture must produce.
  The plugins use it to do their work and the tests use it to write input
  files and compute expected results, so there is one definition of each
  behaviour. It uses only arithmetic that gives the same bits natively and in
  WebAssembly.
- `support` is the guest-side block arena allocator that keeps `process` away
  from the general-purpose allocator. It is a small stand-in for the support
  library the plugin SDK will provide.
- `plugins/*` are the plugins. Each has a `manifest.toml` beside its source.

## Rules

The same rules as the player's code apply (see `CLAUDE.md`), with one standing
exception: each plugin has a `bindings` module holding the code `wit-bindgen`
generates, which uses `unsafe` to pass values across the component boundary.

All fixtures are written in Rust. A fixture in C would need a C compiler for
WebAssembly on every machine that runs the tests.
