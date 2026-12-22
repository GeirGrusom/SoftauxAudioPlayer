//! A fresh install: the player run from an install tree, with nothing of
//! the listener's own yet.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use softaux_package_tool::{Arch, Stage, stage};
use softaux_plugin_host::package::PACKAGE_EXTENSION;
use softaux_test_fixtures::Fixture;
use softaux_test_fixtures::model::sxpcm;
use tempfile::TempDir;

/// An install tree built with the player under test and these bundled
/// plugins, beside empty directories for what the listener will come to
/// have, and a short file to play.
struct Install {
    directory: TempDir,
}

impl Install {
    fn new(bundled: &[(&str, Fixture)]) -> Self {
        let packages: Vec<(String, Vec<u8>)> = bundled
            .iter()
            .map(|(name, fixture)| ((*name).to_owned(), fixture.package().to_vec()))
            .collect();
        Self::of_packages(&packages)
    }

    /// An install tree with these plugin packages, by name, bundled.
    fn of_packages(bundled: &[(String, Vec<u8>)]) -> Self {
        let directory = TempDir::new().unwrap();
        let at = |name: &str| directory.path().join(name);
        std::fs::write(at("icon.svg"), b"<svg/>").unwrap();
        let plugins: Vec<PathBuf> = bundled
            .iter()
            .map(|(name, package)| {
                let path = at(&format!("{name}.{PACKAGE_EXTENSION}"));
                std::fs::write(&path, package).unwrap();
                path
            })
            .collect();
        stage(&Stage {
            prefix: at("tree"),
            executable: env!("CARGO_BIN_EXE_softaux-player").into(),
            arch: Arch::of_host().expect("the tests run on x86-64 or ARM64"),
            plugins,
            icon: at("icon.svg"),
        })
        .unwrap();
        // Half a second of stereo at the device's rate.
        let header = sxpcm::Header {
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: 16,
            frames: 24_000,
            tags: Vec::new(),
            picture: None,
        };
        std::fs::write(
            at("half-second.sxpcm"),
            sxpcm::write_file(&header, &vec![0; 48_000]),
        )
        .unwrap();
        Self { directory }
    }

    /// Runs the installed player, which is told nothing of where its
    /// bundled plugins are, gives it `commands`, and returns the lines it
    /// printed up to and including the first that `done` accepts.
    fn run(&self, commands: &str, done: impl Fn(&str) -> bool) -> Vec<String> {
        let at = |name: &str| self.directory.path().join(name);
        let mut player = Command::new(at("tree/bin/softaux-player"))
            .arg("--headless")
            .arg("--no-sound")
            .arg("--no-desktop")
            .arg("--plugins")
            .arg(at("plugins"))
            .arg("--cache")
            .arg(at("cache"))
            .arg("--config")
            .arg(at("config"))
            .arg("--playlists")
            .arg(at("playlists"))
            .arg("--library")
            .arg(at("library.db"))
            .arg(at("half-second.sxpcm"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = player.stdin.take().unwrap();
        let stdout = BufReader::new(player.stdout.take().unwrap());
        let (lines_in, lines_out) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if lines_in.send(line).is_err() {
                    return;
                }
            }
        });
        stdin.write_all(commands.as_bytes()).unwrap();
        let mut lines = Vec::new();
        while let Ok(line) = lines_out.recv_timeout(Duration::from_secs(30)) {
            let last = done(&line);
            lines.push(line);
            if last {
                break;
            }
        }
        stdin.write_all(b"quit\n").unwrap();
        drop(stdin);
        player.wait().unwrap();
        lines
    }
}

impl Drop for Install {
    fn drop(&mut self) {
        // The bundled plugins are staged where nothing may be written, and
        // a directory like that cannot be emptied: left as it is, the tree
        // would stay behind when the temporary directory is removed.
        let mut directories = vec![self.directory.path().to_path_buf()];
        while let Some(directory) = directories.pop() {
            let Ok(metadata) = std::fs::metadata(&directory) else {
                continue;
            };
            let mut permissions = metadata.permissions();
            permissions.set_mode(permissions.mode() | 0o700);
            let _ = std::fs::set_permissions(&directory, permissions);
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            directories.extend(
                entries
                    .flatten()
                    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                    .map(|entry| entry.path()),
            );
        }
    }
}

fn with_decoders() -> Install {
    Install::new(&[("pcm", Fixture::PcmDecoder), ("tone", Fixture::ToneDecoder)])
}

// nornheim: SOFT-36/AC6
#[test]
fn fresh_install_finds_its_bundled_plugins_from_where_it_is_installed() {
    let install = with_decoders();

    let lines = install.run("", |line| line.starts_with("plugins:"));

    assert_eq!(
        lines.last().map(String::as_str),
        Some("plugins: org.softaux.fixture.pcm-decoder org.softaux.fixture.tone-decoder")
    );
}

// nornheim: SOFT-36/AC6
#[test]
fn fresh_install_loads_every_bundled_plugin_from_its_precompiled_code() {
    let install = with_decoders();

    let lines = install.run("", |line| line.starts_with("code:"));

    assert_eq!(
        lines.last().map(String::as_str),
        Some("code: 2 precompiled, 0 from the cache, 0 compiled")
    );
}

// nornheim: SOFT-36/AC6
#[test]
fn fresh_install_plays_a_file_with_a_bundled_decoder() {
    let install = with_decoders();

    let lines = install.run("play\n", |line| line.starts_with("transport: playing"));

    assert_eq!(
        lines.last().map(String::as_str),
        Some("transport: playing entry=1 duration=0.50 seekable=true")
    );
}

/// An install tree with the plugins the player's build bundles, which
/// `ci/fetch-plugins.sh` downloads.
fn with_the_bundled_plugins() -> Install {
    let directory =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bundled-plugins");
    let mut packages: Vec<(String, Vec<u8>)> = std::fs::read_dir(&directory)
        .expect("the bundled plugins are missing: run ci/fetch-plugins.sh")
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().and_then(|end| end.to_str()) == Some(PACKAGE_EXTENSION))
        .map(|path| {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read(&path).unwrap())
        })
        .collect();
    packages.sort();
    Install::of_packages(&packages)
}

// nornheim: SOFT-48, SOFT-54, SOFT-60, SOFT-77, SOFT-103, SOFT-116, SOFT-124, SOFT-139
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn fresh_install_with_the_bundled_plugins_has_the_eight_that_are_bundled() {
    let install = with_the_bundled_plugins();

    let lines = install.run("", |line| line.starts_with("plugins:"));

    assert_eq!(
        lines.last().map(String::as_str),
        Some(
            "plugins: org.softaux.decoder.dsd org.softaux.dsp.equalizer \
             org.softaux.decoder.flac org.softaux.decoder.mp3 \
             org.softaux.decoder.opus org.softaux.visualizer.spectrum \
             org.softaux.dsp.tempo org.softaux.decoder.wav"
        )
    );
}

// nornheim: SOFT-48, SOFT-103, SOFT-116, SOFT-124, SOFT-139
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn fresh_install_loads_the_bundled_decoders_from_their_precompiled_code() {
    // Run without a window the player has no GPU and loads no visualizer's
    // code, and an effect's is loaded when it is put in the chain, so the
    // five decoders' is all there is to load.
    let install = with_the_bundled_plugins();

    let lines = install.run("", |line| line.starts_with("code:"));

    assert_eq!(
        lines.last().map(String::as_str),
        Some("code: 5 precompiled, 0 from the cache, 0 compiled")
    );
}

// nornheim: SOFT-48, SOFT-54, SOFT-60, SOFT-77, SOFT-103, SOFT-116, SOFT-124, SOFT-139
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn install_tree_holds_precompiled_code_beside_each_bundled_plugin() {
    let install = with_the_bundled_plugins();

    let plugins = install
        .directory
        .path()
        .join("tree/share/softaux-audio-player/plugins");
    let mut precompiled: Vec<String> = std::fs::read_dir(plugins)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".cwasm"))
        .collect();
    precompiled.sort();
    assert_eq!(
        precompiled,
        [
            "dsd-decoder-2.0.0.softaux-plugin.cwasm",
            "equalizer-2.0.0.softaux-plugin.cwasm",
            "flac-decoder-2.0.0.softaux-plugin.cwasm",
            "mp3-decoder-2.0.0.softaux-plugin.cwasm",
            "opus-decoder-2.0.0.softaux-plugin.cwasm",
            "spectrum-analyser-2.0.0.softaux-plugin.cwasm",
            "tempo-and-pitch-2.0.0.softaux-plugin.cwasm",
            "wav-decoder-2.0.0.softaux-plugin.cwasm"
        ]
    );
}

// nornheim: SOFT-36/AC7
#[test]
fn fresh_install_without_decoders_says_that_no_formats_are_available() {
    let install = Install::new(&[]);

    let lines = install.run("", |line| line.starts_with("notice:"));

    assert_eq!(lines.last().map(String::as_str), Some("notice: NoFormats"));
}
