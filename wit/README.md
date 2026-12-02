# Plugin interface package

The WIT package `softaux:plugin`: the contract between the player and decoder,
DSP, visualizer and stretcher plugins. The Plugin Host generates its host bindings from
these files (`crates/plugin-host/src/bindings.rs`), and plugin projects build
against the same files.

| File | Contents |
| --- | --- |
| `types.wit` | Parameter values and changes, track information, errors |
| `host.wit` | Functions every plugin may import |
| `io.wit` | The read-only input stream, imported only by decoders |
| `decoder.wit` | The decoder interface and the `decoder-plugin` world |
| `dsp.wit` | The DSP interface and the `dsp-plugin` world |
| `visualizer.wit` | The visualizer interface and the `visualizer-plugin` world |
| `stretcher.wit` | The stretcher interface and the `stretcher-plugin` world |
| `gpu.wit` | **Placeholder** for the pinned WebGPU interface (SOFT-27) |

The authoritative description of the interface is "Plugin SDK Design" in
Nornheim Architect. The version is `2.0.0`, the major version of the player
it came with: a player loads a plugin built against its own major version and
its own minor version or an older one.

## Checking a change

Building the workspace parses the package and resolves its worlds, because the
Plugin Host and the Visualization Host generate bindings from it. To print the resolved package:

```sh
wasm-tools component wit wit
```

## Notes for implementers

- Every world also imports the `types` interface, although no world lists it.
  WIT adds it because the exported interface uses its types. A check that a
  plugin "imports nothing outside its world" must allow `types`.
- `gpu.wit` declares only the three types `visualizer.wit` refers to. Nothing
  can be drawn through it yet.
