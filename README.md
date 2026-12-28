# Softaux Audio Player

A native desktop audio player for local files, in which file format decoders,
audio effects and visualizations are sandboxed WebAssembly plugins.

The design lives in Nornheim Architect (system "Softaux Audio Player"). Linux
is the first platform; Windows and macOS follow.

## Building

Requires [rustup](https://rustup.rs). The Rust toolchain is pinned in
`rust-toolchain.toml` and is installed automatically on first use.

On Linux the build also needs the development files for fontconfig, Wayland,
X11, xkbcommon, ALSA and PipeWire, and clang (the PipeWire bindings are
generated at build time with libclang). On Debian or Ubuntu:

```sh
sudo apt-get install pkg-config libfontconfig1-dev libwayland-dev libx11-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libxcursor-dev libxi-dev libxrandr-dev \
    libasound2-dev libpipewire-0.3-dev libclang-dev clang libdbus-1-dev
```

If libclang is somewhere the build does not find it, point `LIBCLANG_PATH` at
its directory, in the environment or in a `.cargo/config.toml` of your own
(which is not committed). To build without PipeWire, with audio going through
ALSA only: `cargo build --no-default-features -p softaux-platform`.

The fixture plugins used by the tests are built for WebAssembly; the pinned
toolchain installs that target itself.

Build everything and run all tests:

```sh
cargo test --workspace
```

Run the player:

```sh
cargo run -p softaux-player
```

## Checks

Continuous integration runs these on every change; run them before handing
work over.

| Check | Command |
| --- | --- |
| Formatting | `cargo fmt --all --check` |
| Lints | `cargo clippy --workspace --all-targets --locked -- -D warnings` |
| Tests | `cargo test --workspace --locked` |
| Fixture plugins | The same three commands with `--manifest-path fixtures/Cargo.toml`; see `.github/workflows/ci.yml` for the exact packages and target |
| Bundled plugins | `ci/fetch-plugins.sh`, then `cargo test -p softaux-player --test bundled_dsd --test bundled_flac --test bundled_mp3 --test bundled_opus --test bundled_spectrum --test bundled_wav --test bundled_equalizer --test bundled_tempo --test installed -- --ignored` |
| Dependency licences | `cargo deny check licenses sources` (needs `cargo-deny`) |
| Miri, for modules that use unsafe | `ci/miri-unsafe-modules.sh` (needs a nightly toolchain with `miri`) |

CI runs the workspace tests on Linux and Windows, and writes the Linux test
results as TRX files with `ci/test-trx.py`.

## Bundled plugins

The player decodes nothing itself: every format is a decoder plugin. The
plugins it ships with are built and released in their own repository,
[SoftauxAudioPlayerPlugins](https://github.com/GeirGrusom/SoftauxAudioPlayerPlugins),
and are not built here.

| Plugin | What it is |
| --- | --- |
| FLAC decoder | Plays FLAC files |
| MP3 decoder | Plays MP3 files (MPEG-1, MPEG-2 and MPEG-2.5 Layer III). Built on [nanomp3](https://crates.io/crates/nanomp3), a port of minimp3 to safe Rust, under MIT or Apache-2.0 |
| DSD decoder | Plays DSD in DSF files, from DSD64 to DSD512, by making PCM of it |
| Opus decoder | Plays Opus files. Built on [opuscule](https://crates.io/crates/opuscule), a translation of the Opus reference decoder to Rust, under MPL-2.0 |
| WAV decoder | Plays WAV files of uncompressed audio: 8 to 32 bits, and 32- and 64-bit floating point |
| Equalizer | An effect |
| Tempo and pitch | An effect |
| Spectrum analyser | A visualizer |

`packaging/bundled-plugins.txt` names the release and the SHA-256 of each
package the player is bundled with. `ci/fetch-plugins.sh` downloads them
into `target/bundled-plugins` and checks the sums. The build workflow does
that for every build and puts the packages into the install tree.
`ci/package-linux.sh` compiles each for the tree's architecture. The Windows
tree carries the packages without precompiled code, so the player compiles
them into the listener's cache on first use.

The tests that play files with the bundled plugins need the packages, so
they are ignored until the script has been run. They are not needed for
anything else: the other tests use the fixture plugins in `fixtures/`.

## Layout

| Path | Contents |
| --- | --- |
| `crates/player` | The application binary |
| `crates/ui-shell` | The Slint user interface |
| `crates/playback-core` | Transport, queue, plugin configuration, persistence |
| `crates/audio-engine` | Decode, convert, DSP chain, device output |
| `crates/plugin-host` | Wasmtime, plugin packages, sandbox and limits |
| `crates/visualization-host` | Analysis frames, visualizer scheduling, the WebGPU interface |
| `crates/library` | Sources, tags, cover art, playlists, measuring loudness in the background |
| `crates/loudness` | How loud audio is, in LUFS (ITU-R BS.1770, EBU R128) |
| `crates/platform` | Operating system layers behind platform-neutral interfaces |
| `crates/test-fixtures` | Builds the fixture plugins and hands them to tests |
| `wit` | The plugin interface package `softaux:plugin` |
| `fixtures` | Test fixture plugins, a workspace of their own built for WebAssembly. Never shipped |
| `prototypes` | The experiments that settled open design questions, with their write-ups |

Code that depends on an operating system belongs in `crates/platform` and
nowhere else.

## Dependency versions

Wasmtime, wgpu and Slint are pinned to exact versions in the root `Cargo.toml`
under `[workspace.dependencies]`. Crates refer to them with `workspace = true`
and never state a version of their own.

## Rules for contributors and agents

See [CLAUDE.md](CLAUDE.md): when unsafe Rust is allowed, how tests are written,
and the git rules.

## Licence

GPL-3.0-only. See [LICENSING.md](LICENSING.md) for the Slint licence choice and
the dependency licence policy.
