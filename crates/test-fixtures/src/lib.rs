//! The test fixture plugins, ready for tests to load.
//!
//! The plugins are written in `fixtures/` and built for WebAssembly by this
//! crate's build script. Each is available as a component, as its manifest,
//! and as a plugin package. They exist so that the player's tests have
//! plugins to run, including ones that misbehave in ways no real plugin
//! project would publish. They are never shipped.
//!
//! [`model`] defines the file formats the fixture decoders read and the
//! output every fixture must produce, so tests can write input files and
//! compute expected results.

pub use softaux_fixture_model as model;

/// One of the fixture plugins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fixture {
    /// DSP: a gain with latency and a tail. See [`model::gain`].
    Gain,
    /// DSP: plays faster or slower by leaving out or repeating frames, so
    /// it gives back another number of frames than it reads. See
    /// [`model::rate`].
    Rate,
    /// DSP: passes audio through or misbehaves. See [`model::faulty_dsp`].
    FaultyDsp,
    /// DSP: imports a WASI interface, which is outside its world, and must be
    /// rejected.
    ExtraImport,
    /// DSP: calls the host's log and asset functions. See [`model::host_calls`].
    HostCalls,
    /// Decoder for uncompressed test audio. See [`model::sxpcm`].
    PcmDecoder,
    /// Decoder that synthesizes a tone. See [`model::sxtone`].
    ToneDecoder,
    /// Decoder that misbehaves. See [`model::faulty_decoder`].
    FaultyDecoder,
    /// Visualizer that fills the target with a colour worked out from the
    /// audio, or misbehaves. See [`model::visualizer`].
    Visualizer,
    /// Stretcher: changes the tempo by repeating frames or leaving them out.
    /// See [`model::stretcher`].
    Stretcher,
    /// Stretcher: passes audio through or misbehaves. See
    /// [`model::faulty_stretcher`].
    FaultyStretcher,
    /// Stretcher: imports a WASI interface, which is outside its world, and
    /// must be rejected.
    StretcherExtraImport,
}

macro_rules! built {
    ($directory:literal) => {
        Built {
            id: concat!("org.softaux.fixture.", $directory),
            component: include_bytes!(concat!(env!("OUT_DIR"), "/", $directory, ".wasm")),
            package: include_bytes!(concat!(env!("OUT_DIR"), "/", $directory, ".package")),
            manifest: include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../fixtures/plugins/",
                $directory,
                "/manifest.toml"
            )),
        }
    };
}

struct Built {
    id: &'static str,
    component: &'static [u8],
    package: &'static [u8],
    manifest: &'static str,
}

impl Fixture {
    pub const ALL: [Fixture; 12] = [
        Fixture::Gain,
        Fixture::Rate,
        Fixture::FaultyDsp,
        Fixture::ExtraImport,
        Fixture::HostCalls,
        Fixture::PcmDecoder,
        Fixture::ToneDecoder,
        Fixture::FaultyDecoder,
        Fixture::Visualizer,
        Fixture::Stretcher,
        Fixture::FaultyStretcher,
        Fixture::StretcherExtraImport,
    ];

    fn built(self) -> Built {
        match self {
            Fixture::Gain => built!("gain"),
            Fixture::Rate => built!("rate"),
            Fixture::FaultyDsp => built!("faulty-dsp"),
            Fixture::ExtraImport => built!("extra-import"),
            Fixture::HostCalls => built!("host-calls"),
            Fixture::PcmDecoder => built!("pcm-decoder"),
            Fixture::ToneDecoder => built!("tone-decoder"),
            Fixture::FaultyDecoder => built!("faulty-decoder"),
            Fixture::Visualizer => built!("visualizer"),
            Fixture::Stretcher => built!("stretcher"),
            Fixture::FaultyStretcher => built!("faulty-stretcher"),
            Fixture::StretcherExtraImport => built!("stretcher-extra-import"),
        }
    }

    /// The plugin id in the fixture's manifest.
    pub fn id(self) -> &'static str {
        self.built().id
    }

    /// The fixture as a WebAssembly component.
    pub fn component(self) -> &'static [u8] {
        self.built().component
    }

    /// The fixture's `manifest.toml`.
    pub fn manifest(self) -> &'static str {
        self.built().manifest
    }

    /// The fixture as a plugin package: a zip archive holding `manifest.toml`,
    /// `plugin.wasm` and the fixture's assets, if it has any.
    pub fn package(self) -> &'static [u8] {
        self.built().package
    }
}
