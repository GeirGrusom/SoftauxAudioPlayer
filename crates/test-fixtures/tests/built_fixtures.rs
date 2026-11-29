//! The fixtures as built: each is a component of the right kind, and each
//! package holds what a plugin package must hold.

use std::io::Cursor;

use softaux_test_fixtures::Fixture;
use wasmtime::Engine;
use wasmtime::component::Component;

const DSP: &str = "softaux:plugin/dsp@0.1.0";
const DECODER: &str = "softaux:plugin/decoder@0.1.0";

fn exports(fixture: Fixture) -> Vec<String> {
    let engine = Engine::default();
    let component = Component::new(&engine, fixture.component()).unwrap();
    component
        .component_type()
        .exports(&engine)
        .map(|(name, _)| name.to_owned())
        .collect()
}

fn imports(fixture: Fixture) -> Vec<String> {
    let engine = Engine::default();
    let component = Component::new(&engine, fixture.component()).unwrap();
    component
        .component_type()
        .imports(&engine)
        .map(|(name, _)| name.to_owned())
        .collect()
}

fn package_entries(fixture: Fixture) -> Vec<String> {
    let archive = zip::ZipArchive::new(Cursor::new(fixture.package())).unwrap();
    archive
        .file_names()
        .map(|name| name.unwrap().into_owned())
        .collect()
}

#[test]
fn gain_component_exports_the_dsp_interface() {
    assert_eq!(exports(Fixture::Gain), [DSP]);
}

#[test]
fn faulty_dsp_component_exports_the_dsp_interface() {
    assert_eq!(exports(Fixture::FaultyDsp), [DSP]);
}

#[test]
fn pcm_decoder_component_exports_the_decoder_interface() {
    assert_eq!(exports(Fixture::PcmDecoder), [DECODER]);
}

#[test]
fn tone_decoder_component_exports_the_decoder_interface() {
    assert_eq!(exports(Fixture::ToneDecoder), [DECODER]);
}

#[test]
fn faulty_decoder_component_exports_the_decoder_interface() {
    assert_eq!(exports(Fixture::FaultyDecoder), [DECODER]);
}

#[test]
fn gain_component_imports_only_the_shared_types() {
    assert_eq!(imports(Fixture::Gain), ["softaux:plugin/types@0.1.0"]);
}

#[test]
fn pcm_decoder_component_imports_the_input_stream_and_the_shared_types() {
    assert_eq!(
        imports(Fixture::PcmDecoder),
        ["softaux:plugin/io@0.1.0", "softaux:plugin/types@0.1.0"]
    );
}

#[test]
fn extra_import_component_imports_the_interface_outside_its_world() {
    assert_eq!(
        imports(Fixture::ExtraImport),
        ["fixture:extra/secret", "softaux:plugin/types@0.1.0"]
    );
}

#[test]
fn package_holds_the_manifest_and_the_component() {
    let mut entries = package_entries(Fixture::Gain);
    entries.sort();

    assert_eq!(entries, ["manifest.toml", "plugin.wasm"]);
}

#[test]
fn fixture_id_is_the_id_in_its_manifest() {
    let ids_in_manifests = Fixture::ALL.map(|fixture| {
        fixture
            .manifest()
            .lines()
            .find_map(|line| line.strip_prefix("id = "))
            .map(|id| id.trim_matches('"').to_owned())
    });

    assert_eq!(
        ids_in_manifests,
        Fixture::ALL.map(|fixture| Some(fixture.id().to_owned()))
    );
}
