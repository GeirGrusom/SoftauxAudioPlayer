//! Builds the fixture plugins in `fixtures/` for WebAssembly, turns each into
//! a component, and packs each into a plugin package (a zip archive holding
//! `manifest.toml` and `plugin.wasm`). The results are written to `OUT_DIR`
//! and embedded by `src/lib.rs`.

use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use wit_component::ComponentEncoder;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

/// Directory under `fixtures/plugins` and the name of the module Cargo builds.
const PLUGINS: [(&str, &str); 12] = [
    ("gain", "fixture_gain"),
    ("rate", "fixture_rate"),
    ("faulty-dsp", "fixture_faulty_dsp"),
    ("extra-import", "fixture_extra_import"),
    ("host-calls", "fixture_host_calls"),
    ("pcm-decoder", "fixture_pcm_decoder"),
    ("tone-decoder", "fixture_tone_decoder"),
    ("faulty-decoder", "fixture_faulty_decoder"),
    ("visualizer", "fixture_visualizer"),
    ("stretcher", "fixture_stretcher"),
    ("faulty-stretcher", "fixture_faulty_stretcher"),
    ("stretcher-extra-import", "fixture_stretcher_extra_import"),
];

const WASM_TARGET: &str = "wasm32-unknown-unknown";

fn main() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("set by Cargo"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("set by Cargo"));
    let repository = manifest_dir.join("../..");
    let fixtures = repository.join("fixtures");

    for input in ["Cargo.toml", "Cargo.lock", "model", "support", "plugins"] {
        println!("cargo::rerun-if-changed={}", fixtures.join(input).display());
    }
    println!(
        "cargo::rerun-if-changed={}",
        repository.join("wit").display()
    );

    // A target directory of its own, inside the player's, so the two builds
    // never wait on each other's lock and both are cached together.
    let target_dir = repository.join("target").join("fixtures");
    build_plugins(&fixtures, &target_dir);

    for (directory, module_name) in PLUGINS {
        let module_path = target_dir
            .join(WASM_TARGET)
            .join("release")
            .join(format!("{module_name}.wasm"));
        let module = fs::read(&module_path)
            .unwrap_or_else(|error| panic!("reading {}: {error}", module_path.display()));
        let component = ComponentEncoder::default()
            .module(&module)
            .and_then(|encoder| encoder.validate(true).encode())
            .unwrap_or_else(|error| panic!("making a component of {directory}: {error:#}"));
        fs::write(out_dir.join(format!("{directory}.wasm")), &component)
            .expect("writing the component");

        let plugin_directory = fixtures.join("plugins").join(directory);
        let manifest = fs::read(plugin_directory.join("manifest.toml"))
            .unwrap_or_else(|error| panic!("reading the manifest of {directory}: {error}"));
        write_package(
            &out_dir.join(format!("{directory}.package")),
            &manifest,
            &component,
            &assets_of(&plugin_directory),
        );
    }
}

/// The files in a plugin's `assets` directory, by name, in name order.
fn assets_of(plugin_directory: &Path) -> Vec<(String, Vec<u8>)> {
    let Ok(listing) = fs::read_dir(plugin_directory.join("assets")) else {
        return Vec::new();
    };
    let mut assets: Vec<(String, Vec<u8>)> = listing
        .map(|entry| {
            let entry = entry.expect("listing the assets");
            let name = entry.file_name().into_string().expect("a UTF-8 asset name");
            (name, fs::read(entry.path()).expect("reading an asset"))
        })
        .collect();
    assets.sort();
    assets
}

fn build_plugins(fixtures: &Path, target_dir: &Path) {
    let cargo = env::var_os("CARGO").expect("set by Cargo");
    let status = Command::new(cargo)
        .current_dir(fixtures)
        .args([
            "build",
            "--release",
            "--locked",
            "--target",
            WASM_TARGET,
            "--target-dir",
        ])
        .arg(target_dir)
        // The fixtures are built the same way whatever is being done to the
        // crate that embeds them: no inherited flags, and no lint or
        // interpreter wrapper in place of the compiler.
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .status()
        .expect("running cargo to build the fixture plugins");
    assert!(status.success(), "building the fixture plugins failed");
}

fn write_package(path: &Path, manifest: &[u8], component: &[u8], assets: &[(String, Vec<u8>)]) {
    let mut archive = ZipWriter::new(File::create(path).expect("creating the package"));
    let options = SimpleFileOptions::default();
    let mut entries = vec![
        ("manifest.toml".to_owned(), manifest),
        ("plugin.wasm".to_owned(), component),
    ];
    for (name, contents) in assets {
        entries.push((format!("assets/{name}"), contents));
    }
    for (name, contents) in entries {
        archive
            .start_file(name, options)
            .expect("starting a package entry");
        archive
            .write_all(contents)
            .expect("writing a package entry");
    }
    archive.finish().expect("finishing the package");
}
