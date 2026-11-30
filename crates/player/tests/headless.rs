//! The player driven from the command line, with no user interface: the
//! built binary, real plugins from a directory, a real file, and an output
//! that plays to nobody at a device's pace.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use softaux_plugin_host::package::PACKAGE_EXTENSION;
use softaux_test_fixtures::Fixture;
use softaux_test_fixtures::model::sxpcm;
use tempfile::TempDir;

/// A directory with the fixture decoder installed and a short file to play.
struct Setup {
    directory: TempDir,
}

impl Setup {
    fn new() -> Self {
        let directory = TempDir::new().unwrap();
        let plugins = directory.path().join("plugins");
        std::fs::create_dir(&plugins).unwrap();
        std::fs::write(
            plugins.join(format!("pcm.{PACKAGE_EXTENSION}")),
            Fixture::PcmDecoder.package(),
        )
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
            directory.path().join("half-second.sxpcm"),
            sxpcm::write_file(&header, &vec![0; 48_000]),
        )
        .unwrap();
        Self { directory }
    }

    /// Runs the player on `files`, gives it `commands` and then waits until
    /// it has printed `until` before telling it to quit. Returns the lines
    /// it printed about the transport.
    fn run(&self, files: &[&str], commands: &str, until: &str) -> Vec<String> {
        let mut player = Command::new(env!("CARGO_BIN_EXE_softaux-player"))
            .arg("--headless")
            .arg("--no-sound")
            .arg("--plugins")
            .arg(self.directory.path().join("plugins"))
            .arg("--cache")
            .arg(self.directory.path().join("cache"))
            .args(files.iter().map(|file| self.directory.path().join(file)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = player.stdin.take().unwrap();
        stdin.write_all(commands.as_bytes()).unwrap();

        let stdout = BufReader::new(player.stdout.take().unwrap());
        let (lines_in, lines_out) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if lines_in.send(line).is_err() {
                    return;
                }
            }
        });
        let mut transport = Vec::new();
        while let Ok(line) = lines_out.recv_timeout(Duration::from_secs(30)) {
            if let Some(state) = line.strip_prefix("transport: ") {
                transport.push(state.to_owned());
                if state.starts_with(until) {
                    break;
                }
            }
        }
        stdin.write_all(b"quit\n").unwrap();
        drop(stdin);
        player.wait().unwrap();
        transport
    }
}

#[test]
fn file_played_from_the_command_line_goes_from_loading_to_playing_to_stopped() {
    let setup = Setup::new();

    let transport = setup.run(&["half-second.sxpcm"], "play\n", "stopped entry=1");

    assert_eq!(
        transport,
        [
            "stopped entry=none duration=unknown seekable=false",
            "loading entry=1 duration=unknown seekable=false",
            "loading entry=1 duration=0.50 seekable=true",
            "playing entry=1 duration=0.50 seekable=true",
            "stopped entry=1 duration=unknown seekable=false",
        ]
    );
}

#[test]
fn second_file_follows_the_first_while_staying_in_playing() {
    let setup = Setup::new();

    let transport = setup.run(
        &["half-second.sxpcm", "half-second.sxpcm"],
        "play\n",
        "stopped entry=2",
    );

    assert_eq!(
        transport[3..],
        [
            "playing entry=1 duration=0.50 seekable=true",
            "playing entry=2 duration=0.50 seekable=true",
            "stopped entry=2 duration=unknown seekable=false",
        ]
    );
}

#[test]
fn file_that_is_not_there_is_passed_over_for_the_next() {
    let setup = Setup::new();

    let transport = setup.run(
        &["missing.sxpcm", "half-second.sxpcm"],
        "play\n",
        "playing entry=2",
    );

    assert_eq!(
        transport.last().map(String::as_str),
        Some("playing entry=2 duration=0.50 seekable=true")
    );
}

#[test]
fn folder_named_on_the_command_line_is_played_file_by_file_in_name_order() {
    let setup = Setup::new();
    let album = setup.directory.path().join("album");
    std::fs::create_dir(&album).unwrap();
    for name in ["1.sxpcm", "2.sxpcm"] {
        std::fs::copy(
            setup.directory.path().join("half-second.sxpcm"),
            album.join(name),
        )
        .unwrap();
    }

    let transport = setup.run(&["album"], "play\n", "stopped entry=2");

    assert_eq!(
        transport[3..],
        [
            "playing entry=1 duration=0.50 seekable=true",
            "playing entry=2 duration=0.50 seekable=true",
            "stopped entry=2 duration=unknown seekable=false",
        ]
    );
}

#[test]
fn next_command_moves_playback_to_the_second_file() {
    let setup = Setup::new();

    let transport = setup.run(
        &["half-second.sxpcm", "half-second.sxpcm"],
        "play\nnext\n",
        "playing entry=2",
    );

    assert_eq!(
        transport.last().map(String::as_str),
        Some("playing entry=2 duration=0.50 seekable=true")
    );
}
