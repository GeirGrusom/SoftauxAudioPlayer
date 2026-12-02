//! Checking a plugin's component against the world for its kind, without
//! compiling it.
//!
//! A plugin may export exactly the interface of its kind and import only what
//! that kind's world offers. Anything else is refused before compilation, with
//! a message that names what does not fit. This is the static half of the
//! sandbox: a component that imports nothing but its world's interfaces has no
//! way to reach the file system, the network or a clock, because the host
//! links nothing else.

use wit_parser::decoding::{DecodedWasm, decode};
use wit_parser::{Resolve, WorldKey};

use crate::manifest::{ApiVersion, Manifest, PluginKind};

/// The version of the plugin interface this host implements: the version of
/// the WIT package in `wit/`.
pub const HOST_API: ApiVersion = ApiVersion::new(0, 1);

/// The WIT package all plugin interfaces belong to.
const PACKAGE: &str = "softaux:plugin";

/// Why a component was refused.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ComponentError {
    #[error("plugin.wasm is not a WebAssembly component: {0}")]
    NotAComponent(String),
    #[error("the component does not export the {kind} interface; it exports: {exports}")]
    MissingExport { kind: PluginKind, exports: String },
    #[error(
        "the manifest says this is a {manifest} plugin, but the component exports the {exported} interface"
    )]
    WrongKind {
        manifest: PluginKind,
        exported: String,
    },
    #[error("the component exports more than its world allows: {0}")]
    UnexpectedExports(String),
    #[error(
        "the manifest says interface version {manifest}, but the component was built against {component}"
    )]
    VersionMismatch {
        manifest: ApiVersion,
        component: String,
    },
    #[error("the plugin needs interface version {plugin}, and this player implements {host}")]
    UnsupportedVersion {
        plugin: ApiVersion,
        host: ApiVersion,
    },
    #[error("the component imports what a {kind} plugin may not use: {imports}.{hint}")]
    ForeignImports {
        kind: PluginKind,
        imports: String,
        hint: &'static str,
    },
}

/// A plugin interface a component names, such as `softaux:plugin/dsp@0.1.0`.
struct InterfaceName<'a> {
    interface: &'a str,
    version: &'a str,
}

fn plugin_interface(id: &str) -> Option<InterfaceName<'_>> {
    let rest = id.strip_prefix(PACKAGE)?.strip_prefix('/')?;
    let (interface, version) = rest.split_once('@')?;
    Some(InterfaceName { interface, version })
}

fn names<'a>(resolve: &Resolve, keys: impl Iterator<Item = &'a WorldKey>) -> Vec<String> {
    keys.map(|key| match key {
        WorldKey::Interface(interface) => resolve
            .id_of(*interface)
            .unwrap_or_else(|| "an unnamed interface".to_owned()),
        WorldKey::Name(name) => name.clone(),
    })
    .collect()
}

/// The interfaces a plugin of `kind` may import, besides the shared types.
fn allowed_imports(kind: PluginKind) -> &'static [&'static str] {
    match kind {
        PluginKind::Decoder => &["types", "host", "io"],
        PluginKind::Dsp => &["types", "host"],
        PluginKind::Visualizer => &["types", "host", "gpu"],
        PluginKind::Stretcher => &["types", "host"],
    }
}

/// What is added to the message when a plugin imports WASI.
pub(crate) const WASI_HINT: &str = " WASI imports usually come from the toolchain: build for a target without WASI, such as wasm32-unknown-unknown for Rust";

/// What usually causes a set of foreign imports, for the error message.
fn hint_for(imports: &[String]) -> &'static str {
    if imports.iter().any(|import| import.starts_with("wasi:")) {
        WASI_HINT
    } else {
        ""
    }
}

/// Checks `component` against the world for the manifest's kind, as this host
/// implements it.
pub fn check_component(manifest: &Manifest, component: &[u8]) -> Result<(), ComponentError> {
    check_component_for_host(manifest, component, HOST_API)
}

/// As [`check_component`], for a host implementing `host`.
pub fn check_component_for_host(
    manifest: &Manifest,
    component: &[u8],
    host: ApiVersion,
) -> Result<(), ComponentError> {
    let (resolve, world) = match decode(component) {
        Ok(DecodedWasm::Component(resolve, world)) => (resolve, world),
        Ok(DecodedWasm::WitPackage(..)) => {
            return Err(ComponentError::NotAComponent(
                "it is a WIT package, not a component".into(),
            ));
        }
        Err(error) => return Err(ComponentError::NotAComponent(format!("{error:#}"))),
    };
    let world = &resolve.worlds[world];
    let exports = names(&resolve, world.exports.keys());
    let imports = names(&resolve, world.imports.keys());
    let kind = manifest.kind;

    // The export decides what the component is.
    let exported: Vec<&String> = exports
        .iter()
        .filter(|export| plugin_interface(export).is_some())
        .collect();
    let Some(export) = exported.first() else {
        return Err(ComponentError::MissingExport {
            kind,
            exports: if exports.is_empty() {
                "nothing".into()
            } else {
                exports.join(", ")
            },
        });
    };
    let name = plugin_interface(export).expect("filtered above");
    if name.interface != kind.name() {
        return Err(ComponentError::WrongKind {
            manifest: kind,
            exported: name.interface.to_owned(),
        });
    }
    if exports.len() > 1 {
        let others: Vec<&str> = exports
            .iter()
            .filter(|other| other != export)
            .map(String::as_str)
            .collect();
        return Err(ComponentError::UnexpectedExports(others.join(", ")));
    }

    let built_against = semver::Version::parse(name.version)
        .ok()
        .map(|version| ApiVersion::new(version.major, version.minor));
    if built_against != Some(manifest.api) {
        return Err(ComponentError::VersionMismatch {
            manifest: manifest.api,
            component: name.version.to_owned(),
        });
    }
    if !host.loads(manifest.api) {
        return Err(ComponentError::UnsupportedVersion {
            plugin: manifest.api,
            host,
        });
    }

    let foreign: Vec<String> = imports
        .iter()
        .filter(|import| {
            !plugin_interface(import).is_some_and(|imported| {
                imported.version == name.version
                    && allowed_imports(kind).contains(&imported.interface)
            })
        })
        .cloned()
        .collect();
    if !foreign.is_empty() {
        return Err(ComponentError::ForeignImports {
            kind,
            hint: hint_for(&foreign),
            imports: foreign.join(", "),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use softaux_test_fixtures::Fixture;

    use super::*;

    fn manifest(fixture: Fixture) -> Manifest {
        Manifest::parse(fixture.manifest()).unwrap()
    }

    // nornheim: SOFT-6
    #[test]
    fn dsp_fixture_passes_for_its_own_manifest() {
        assert_eq!(
            check_component(&manifest(Fixture::Gain), Fixture::Gain.component()),
            Ok(())
        );
    }

    // nornheim: SOFT-6
    #[test]
    fn decoder_fixture_that_imports_the_input_stream_passes() {
        assert_eq!(
            check_component(
                &manifest(Fixture::PcmDecoder),
                Fixture::PcmDecoder.component()
            ),
            Ok(())
        );
    }

    // nornheim: SOFT-62/AC3
    #[test]
    fn stretcher_fixture_passes_for_its_own_manifest() {
        assert_eq!(
            check_component(
                &manifest(Fixture::Stretcher),
                Fixture::Stretcher.component()
            ),
            Ok(())
        );
    }

    // nornheim: SOFT-62/AC3
    #[test]
    fn dsp_component_under_a_stretcher_manifest_is_rejected_naming_both_kinds() {
        assert_eq!(
            check_component(&manifest(Fixture::Stretcher), Fixture::Gain.component()),
            Err(ComponentError::WrongKind {
                manifest: PluginKind::Stretcher,
                exported: "dsp".into(),
            })
        );
    }

    // nornheim: SOFT-62/AC3
    #[test]
    fn stretcher_component_under_a_dsp_manifest_is_rejected_naming_both_kinds() {
        assert_eq!(
            check_component(&manifest(Fixture::Gain), Fixture::Stretcher.component()),
            Err(ComponentError::WrongKind {
                manifest: PluginKind::Dsp,
                exported: "stretcher".into(),
            })
        );
    }

    // nornheim: SOFT-62/AC3
    #[test]
    fn stretcher_component_importing_wasi_is_rejected_naming_the_import() {
        assert_eq!(
            check_component(
                &manifest(Fixture::StretcherExtraImport),
                Fixture::StretcherExtraImport.component()
            ),
            Err(ComponentError::ForeignImports {
                kind: PluginKind::Stretcher,
                imports: "wasi:clocks/monotonic-clock@0.2.0".into(),
                hint: WASI_HINT,
            })
        );
    }

    // nornheim: SOFT-6/AC3
    #[test]
    fn component_importing_wasi_is_rejected_naming_the_import_and_the_usual_cause() {
        assert_eq!(
            check_component(
                &manifest(Fixture::ExtraImport),
                Fixture::ExtraImport.component()
            ),
            Err(ComponentError::ForeignImports {
                kind: PluginKind::Dsp,
                imports: "wasi:clocks/monotonic-clock@0.2.0".into(),
                hint: WASI_HINT,
            })
        );
    }

    // nornheim: SOFT-6/AC3
    #[test]
    fn decoder_component_under_a_dsp_manifest_is_rejected_naming_both_kinds() {
        assert_eq!(
            check_component(&manifest(Fixture::Gain), Fixture::PcmDecoder.component()),
            Err(ComponentError::WrongKind {
                manifest: PluginKind::Dsp,
                exported: "decoder".into(),
            })
        );
    }

    // nornheim: SOFT-6/AC7
    #[test]
    fn manifest_version_differing_from_the_component_is_rejected_naming_both() {
        let mut manifest = manifest(Fixture::Gain);
        manifest.api = ApiVersion::new(0, 2);

        assert_eq!(
            check_component(&manifest, Fixture::Gain.component()),
            Err(ComponentError::VersionMismatch {
                manifest: ApiVersion::new(0, 2),
                component: "0.1.0".into(),
            })
        );
    }

    // nornheim: SOFT-6/AC7
    #[test]
    fn plugin_version_the_host_does_not_implement_is_rejected_naming_both() {
        assert_eq!(
            check_component_for_host(
                &manifest(Fixture::Gain),
                Fixture::Gain.component(),
                ApiVersion::new(0, 2)
            ),
            Err(ComponentError::UnsupportedVersion {
                plugin: ApiVersion::new(0, 1),
                host: ApiVersion::new(0, 2),
            })
        );
    }

    // nornheim: SOFT-6
    #[test]
    fn bytes_that_are_not_a_component_are_rejected_as_not_a_component() {
        let result = check_component(&manifest(Fixture::Gain), b"\0asm but not really");

        assert!(matches!(result, Err(ComponentError::NotAComponent(_))));
    }

    // nornheim: SOFT-6
    #[test]
    fn foreign_import_that_is_not_wasi_gets_no_hint() {
        assert_eq!(hint_for(&["vendor:thing/secret".to_owned()]), "");
    }

    // nornheim: SOFT-6
    #[test]
    fn host_interface_version_is_the_version_of_the_wit_package() {
        let wit = include_str!("../../../wit/types.wit");
        let declared = wit
            .lines()
            .find_map(|line| line.strip_prefix("package softaux:plugin@"))
            .map(|version| version.trim_end_matches(';'));

        assert_eq!(declared, Some(format!("{HOST_API}.0").as_str()),);
    }
}
