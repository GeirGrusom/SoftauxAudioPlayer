//! The install tree: what is put where, and that the player's engine takes
//! the native code staged for it.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use softaux_package_tool::{Arch, Stage, StageError, Staged, stage};
use softaux_plugin_host::compile::{CodeCache, CodeSource, CompileWorkers, code_of};
use softaux_plugin_host::engine;
use softaux_plugin_host::package::PACKAGE_EXTENSION;
use softaux_test_fixtures::Fixture;
use tempfile::TempDir;

/// A place to build a tree in, with what a tree is built from beside it: a
/// stand-in executable, an icon, and the fixture plugins as package files.
struct Workshop {
    directory: TempDir,
}

impl Workshop {
    fn new() -> Self {
        let directory = TempDir::new().unwrap();
        std::fs::write(directory.path().join("player"), b"#!/bin/sh\n").unwrap();
        std::fs::write(directory.path().join("icon.svg"), b"<svg/>").unwrap();
        Self { directory }
    }

    fn prefix(&self) -> PathBuf {
        self.directory.path().join("tree")
    }

    fn package(&self, name: &str, fixture: Fixture) -> PathBuf {
        let path = self
            .directory
            .path()
            .join(format!("{name}.{PACKAGE_EXTENSION}"));
        std::fs::write(&path, fixture.package()).unwrap();
        path
    }

    fn stage(&self, arch: Arch, plugins: Vec<PathBuf>) -> Result<Staged, StageError> {
        stage(&Stage {
            prefix: self.prefix(),
            executable: self.directory.path().join("player"),
            arch,
            plugins,
            icon: self.directory.path().join("icon.svg"),
        })
    }

    /// A tree for this machine with the two fixture decoders and an effect.
    fn staged(&self) -> Staged {
        let host = Arch::of_host().expect("the tests run on x86-64 or ARM64");
        self.stage(
            host,
            vec![
                self.package("pcm", Fixture::PcmDecoder),
                self.package("tone", Fixture::ToneDecoder),
                self.package("gain", Fixture::Gain),
            ],
        )
        .unwrap()
    }
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// The machine an object file is for, as its header says.
fn machine(stored: &Path) -> u16 {
    let file = std::fs::read(stored).unwrap();
    let object = code_of(&file).expect("the stored code is intact");
    u16::from_le_bytes([object[18], object[19]])
}

const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;

// nornheim: SOFT-36
#[test]
fn tree_has_the_executable_in_bin_ready_to_run() {
    let workshop = Workshop::new();

    let staged = workshop.staged();

    assert_eq!(
        (staged.executable.clone(), mode(&staged.executable)),
        (workshop.prefix().join("bin/softaux-player"), 0o755)
    );
}

// nornheim: SOFT-36/AC2
#[test]
fn tree_has_each_plugin_package_with_its_native_code_beside_it() {
    let workshop = Workshop::new();

    let staged = workshop.staged();

    let plugins = workshop.prefix().join("share/softaux-audio-player/plugins");
    let mut files: Vec<String> = std::fs::read_dir(plugins)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    assert_eq!(
        (files, staged.plugins.len()),
        (
            vec![
                "gain.softaux-plugin".to_owned(),
                "gain.softaux-plugin.cwasm".to_owned(),
                "pcm.softaux-plugin".to_owned(),
                "pcm.softaux-plugin.cwasm".to_owned(),
                "tone.softaux-plugin".to_owned(),
                "tone.softaux-plugin.cwasm".to_owned(),
            ],
            3
        )
    );
}

// nornheim: SOFT-36/AC2
#[test]
fn bundled_plugins_and_their_directory_are_read_only() {
    let workshop = Workshop::new();

    let staged = workshop.staged();

    let plugin = &staged.plugins[0];
    assert_eq!(
        (
            mode(&plugin.package),
            mode(&plugin.precompiled),
            mode(plugin.package.parent().unwrap())
        ),
        (0o444, 0o444, 0o555)
    );
}

// nornheim: SOFT-36/AC2
#[test]
fn native_code_staged_for_this_machine_is_loaded_by_the_players_engine_as_precompiled() {
    let workshop = Workshop::new();
    let staged = workshop.staged();
    let cache = TempDir::new().unwrap();
    let workers = CompileWorkers::start(
        engine::new().unwrap(),
        CodeCache::new(cache.path().to_owned()),
        1,
    );

    let sources: Vec<CodeSource> = staged
        .plugins
        .iter()
        .map(|plugin| {
            let (_, component) = softaux_plugin_host::catalog::load_package(
                &plugin.package,
                &softaux_plugin_host::package::PackageLimits::default(),
            )
            .unwrap();
            workers
                .load(component, Some(plugin.precompiled.clone()))
                .recv()
                .unwrap()
                .unwrap()
                .source
        })
        .collect();

    assert_eq!(
        sources,
        [
            CodeSource::Precompiled,
            CodeSource::Precompiled,
            CodeSource::Precompiled
        ]
    );
}

// nornheim: SOFT-36/AC2
#[test]
fn native_code_staged_for_arm64_is_arm64_code() {
    let workshop = Workshop::new();

    let staged = workshop
        .stage(Arch::Arm64, vec![workshop.package("gain", Fixture::Gain)])
        .unwrap();

    assert_eq!(machine(&staged.plugins[0].precompiled), EM_AARCH64);
}

// nornheim: SOFT-36/AC2
#[test]
fn native_code_staged_for_x86_64_is_x86_64_code() {
    let workshop = Workshop::new();

    let staged = workshop
        .stage(Arch::X86_64, vec![workshop.package("gain", Fixture::Gain)])
        .unwrap();

    assert_eq!(machine(&staged.plugins[0].precompiled), EM_X86_64);
}

// nornheim: SOFT-36/AC4
#[test]
fn desktop_entry_names_the_executable_the_icon_and_the_bundled_decoders_media_types() {
    let workshop = Workshop::new();

    let staged = workshop.staged();

    let entry = std::fs::read_to_string(&staged.desktop_entry).unwrap();
    let wanted = [
        "Exec=\"softaux-player\" %F",
        "Icon=softaux-player",
        "MimeType=audio/x-sxpcm;audio/x-sxtone;",
    ];
    let found: Vec<&str> = entry.lines().filter(|line| wanted.contains(line)).collect();
    assert_eq!(found, wanted);
}

// nornheim: SOFT-36/AC4
#[test]
fn desktop_entry_and_icon_are_where_a_desktop_looks_for_them() {
    let workshop = Workshop::new();

    let staged = workshop.staged();

    assert_eq!(
        (staged.desktop_entry, staged.icon),
        (
            workshop
                .prefix()
                .join("share/applications/softaux-player.desktop"),
            workshop
                .prefix()
                .join("share/icons/hicolor/scalable/apps/softaux-player.svg")
        )
    );
}

// nornheim: SOFT-36/AC2
#[test]
fn file_that_is_not_a_plugin_is_refused_naming_the_file() {
    let workshop = Workshop::new();
    let broken = workshop
        .directory
        .path()
        .join(format!("broken.{PACKAGE_EXTENSION}"));
    std::fs::write(&broken, b"not a package").unwrap();

    let refused = workshop.stage(Arch::X86_64, vec![broken.clone()]);

    assert!(
        matches!(&refused, Err(StageError::Rejected { package, .. }) if *package == broken),
        "the build ended with {refused:?}"
    );
}

// nornheim: SOFT-36/AC2
#[test]
fn same_plugin_given_twice_is_refused_naming_its_id() {
    let workshop = Workshop::new();

    let refused = workshop.stage(
        Arch::X86_64,
        vec![
            workshop.package("gain", Fixture::Gain),
            workshop.package("gain-again", Fixture::Gain),
        ],
    );

    assert!(
        matches!(&refused, Err(StageError::Duplicate { id }) if id == "org.softaux.fixture.gain"),
        "the build ended with {refused:?}"
    );
}

// nornheim: SOFT-36
#[test]
fn tree_staged_a_second_time_over_the_first_is_the_same_tree() {
    let workshop = Workshop::new();
    let first = workshop.staged();

    let second = workshop.staged();

    assert_eq!(second, first);
}
