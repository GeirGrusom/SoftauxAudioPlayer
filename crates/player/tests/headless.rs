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

/// A player that is running.
struct Running {
    player: std::process::Child,
    stdin: std::process::ChildStdin,
    lines: std::sync::mpsc::Receiver<String>,
}

impl Running {
    /// The lines printed up to and including the first that `done` accepts.
    fn lines_until(&mut self, done: impl Fn(&str) -> bool) -> Vec<String> {
        let mut lines = Vec::new();
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(30)) {
            let last = done(&line);
            lines.push(line);
            if last {
                break;
            }
        }
        lines
    }

    fn quit(mut self) {
        self.stdin.write_all(b"quit\n").unwrap();
        drop(self.stdin);
        self.player.wait().unwrap();
    }
}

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

    /// Starts the player on `files`, with `extra` arguments.
    fn start(&self, extra: &[&std::ffi::OsStr], files: &[&str]) -> Running {
        let mut player = Command::new(env!("CARGO_BIN_EXE_softaux-player"))
            .arg("--headless")
            .arg("--no-sound")
            .arg("--no-desktop")
            .arg("--plugins")
            .arg(self.directory.path().join("plugins"))
            .arg("--cache")
            .arg(self.directory.path().join("cache"))
            .arg("--config")
            .arg(self.directory.path().join("config"))
            .arg("--playlists")
            .arg(self.directory.path().join("playlists"))
            .arg("--library")
            .arg(self.directory.path().join("library.db"))
            .args(extra)
            .args(files.iter().map(|file| self.directory.path().join(file)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = player.stdin.take().unwrap();
        let stdout = BufReader::new(player.stdout.take().unwrap());
        let (lines_in, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if lines_in.send(line).is_err() {
                    return;
                }
            }
        });
        Running {
            player,
            stdin,
            lines,
        }
    }

    /// Runs the player on `files`, gives it `commands` and then waits until
    /// it has printed a line `done` accepts before telling it to quit.
    /// Returns the lines it printed.
    fn run_lines(
        &self,
        files: &[&str],
        commands: &str,
        done: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let mut running = self.start(&[], files);
        running.stdin.write_all(commands.as_bytes()).unwrap();
        let lines = running.lines_until(done);
        running.quit();
        lines
    }

    /// As `run_lines`, for the lines about the transport: waits for one that
    /// starts with `until`.
    fn run(&self, files: &[&str], commands: &str, until: &str) -> Vec<String> {
        let wanted = format!("transport: {until}");
        self.run_lines(files, commands, |line| line.starts_with(&wanted))
            .into_iter()
            .filter_map(|line| line.strip_prefix("transport: ").map(str::to_owned))
            .collect()
    }

    /// Puts a fixture plugin's package in the plugin directory.
    fn with_plugin(self, fixture: Fixture) -> Self {
        std::fs::write(
            self.directory
                .path()
                .join("plugins")
                .join(format!("{}.{PACKAGE_EXTENSION}", fixture.id())),
            fixture.package(),
        )
        .unwrap();
        self
    }
}

// nornheim: SOFT-19/AC6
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

// nornheim: SOFT-19/AC6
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

// nornheim: SOFT-20/AC6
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

// nornheim: SOFT-24/AC3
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

// nornheim: SOFT-19/AC6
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

// nornheim: SOFT-21/AC1
#[test]
fn plugin_added_to_the_chain_becomes_active_with_its_default_values() {
    let setup = Setup::new().with_plugin(Fixture::Gain);
    let gain = Fixture::Gain.id();

    let lines = setup.run_lines(&[], &format!("slot add {gain}\n"), |line| {
        line.ends_with("=active")
    });

    assert_eq!(
        lines.last().map(String::as_str),
        Some(format!("chain: 1:{gain}[gain=1]=active").as_str())
    );
}

// nornheim: SOFT-21/AC3
#[test]
fn parameter_set_from_the_command_line_is_brought_into_the_plugins_range() {
    let setup = Setup::new().with_plugin(Fixture::Gain);
    let gain = Fixture::Gain.id();

    let lines = setup.run_lines(
        &[],
        &format!("slot add {gain}\nparam 1 gain 9.5\n"),
        |line| line.ends_with("[gain=4]=active"),
    );

    assert_eq!(
        lines.last().map(String::as_str),
        Some(format!("chain: 1:{gain}[gain=4]=active").as_str())
    );
}

// nornheim: SOFT-21/AC8
#[test]
fn package_installed_from_a_file_is_listed_among_the_plugins() {
    let setup = Setup::new();
    let package = setup.directory.path().join("downloaded.softaux-plugin");
    std::fs::write(&package, Fixture::Gain.package()).unwrap();
    let gain = Fixture::Gain.id();

    let lines = setup.run_lines(&[], &format!("install {}\n", package.display()), |line| {
        line.starts_with("plugins: ") && line.contains(gain)
    });

    assert_eq!(
        lines.last().map(String::as_str),
        Some(format!("plugins: {gain} {}", Fixture::PcmDecoder.id()).as_str())
    );
}

// nornheim: SOFT-21
#[test]
fn file_that_is_not_a_package_is_refused_with_a_notice_naming_it() {
    let setup = Setup::new();
    let file = setup.directory.path().join("half-second.sxpcm");

    let lines = setup.run_lines(&[], &format!("install {}\n", file.display()), |line| {
        line.starts_with("notice: ")
    });

    assert!(
        lines
            .last()
            .unwrap()
            .starts_with("notice: PluginInstallFailed")
            && lines.last().unwrap().contains("half-second.sxpcm"),
        "the last line was {:?}",
        lines.last()
    );
}

// nornheim: SOFT-21/AC6
#[test]
fn slot_whose_plugin_is_uninstalled_stays_in_the_chain_as_missing() {
    let setup = Setup::new().with_plugin(Fixture::Gain);
    let gain = Fixture::Gain.id();

    let lines = setup.run_lines(
        &[],
        &format!("slot add {gain}\nuninstall {gain}\n"),
        |line| line.ends_with("=missing"),
    );

    assert_eq!(
        lines.last().map(String::as_str),
        Some(format!("chain: 1:{gain}[gain=1]=missing").as_str())
    );
}

// Closing the player and starting it again

// nornheim: SOFT-22/AC8
#[test]
fn player_started_again_is_paused_at_the_entry_it_was_closed_on() {
    let setup = Setup::new();
    setup.run(
        &["half-second.sxpcm", "half-second.sxpcm"],
        "play\nnext\n",
        "playing entry=2",
    );

    let transport = setup.run(&[], "", "paused");

    assert_eq!(
        transport,
        ["paused entry=2 duration=unknown seekable=false"]
    );
}

// nornheim: SOFT-22/AC8
#[test]
fn play_after_starting_again_plays_the_entry_it_was_closed_on() {
    let setup = Setup::new();
    setup.run(
        &["half-second.sxpcm", "half-second.sxpcm"],
        "play\nnext\n",
        "playing entry=2",
    );

    let transport = setup.run(&[], "play\n", "playing");

    assert_eq!(
        transport.last().map(String::as_str),
        Some("playing entry=2 duration=0.50 seekable=true")
    );
}

// nornheim: SOFT-22/AC1
#[test]
fn chain_is_active_with_its_parameter_values_after_the_player_is_started_again() {
    let setup = Setup::new().with_plugin(Fixture::Gain);
    let gain = Fixture::Gain.id();
    setup.run_lines(
        &[],
        &format!("slot add {gain}\nparam 1 gain 2.5\n"),
        |line| line.ends_with("[gain=2.5]=active"),
    );

    let lines = setup.run_lines(&[], "", |line| line.ends_with("=active"));

    assert_eq!(
        lines.last().map(String::as_str),
        Some(format!("chain: 1:{gain}[gain=2.5]=active").as_str())
    );
}

// nornheim: SOFT-22/AC9
#[test]
fn saved_file_that_cannot_be_read_is_announced_when_the_player_starts() {
    let setup = Setup::new();
    let config = setup.directory.path().join("config");
    std::fs::create_dir(&config).unwrap();
    std::fs::write(config.join("queue.toml"), "this is not a queue").unwrap();

    let lines = setup.run_lines(&[], "", |line| line.starts_with("notice: "));

    assert!(
        lines
            .last()
            .unwrap()
            .starts_with("notice: SavedStateUnreadable")
            && lines.last().unwrap().contains("queue.toml.unreadable"),
        "the last line was {:?}",
        lines.last()
    );
}

// nornheim: SOFT-80/AC4
#[test]
fn library_database_that_cannot_be_read_is_announced_when_the_player_starts() {
    let setup = Setup::new();
    std::fs::write(
        setup.directory.path().join("library.db"),
        b"not a database ".repeat(64),
    )
    .unwrap();

    let lines = setup.run_lines(&[], "", |line| line.starts_with("notice: LibraryRemade"));

    assert!(
        lines.last().unwrap().contains("library.db.aside"),
        "the last line was {:?}",
        lines.last()
    );
}

// A second start

// nornheim: SOFT-23/AC3
#[test]
fn file_given_to_a_second_start_is_played_by_the_player_already_running() {
    let setup = Setup::new();
    let socket = setup.directory.path().join("instance.sock");
    let arguments = [
        std::ffi::OsStr::new("--instance-socket"),
        socket.as_os_str(),
    ];
    let mut first = setup.start(&arguments, &[]);
    first.lines_until(|line| line.starts_with("transport: "));

    let mut second = setup.start(&arguments, &["half-second.sxpcm"]);
    second.player.wait().unwrap();

    let lines = first.lines_until(|line| line.starts_with("transport: playing"));
    first.quit();
    assert_eq!(
        lines.last().map(String::as_str),
        Some("transport: playing entry=1 duration=0.50 seekable=true")
    );
}

// nornheim: SOFT-23
#[test]
fn second_start_ends_successfully_once_its_files_are_handed_over() {
    let setup = Setup::new();
    let socket = setup.directory.path().join("instance.sock");
    let arguments = [
        std::ffi::OsStr::new("--instance-socket"),
        socket.as_os_str(),
    ];
    let mut first = setup.start(&arguments, &[]);
    first.lines_until(|line| line.starts_with("transport: "));

    let mut second = setup.start(&arguments, &["half-second.sxpcm"]);
    let status = second.player.wait().unwrap();

    first.quit();
    assert_eq!(status.code(), Some(0));
}

// Playlists

// nornheim: SOFT-24/AC2, SOFT-26/AC3
#[test]
fn playlist_named_on_the_command_line_is_played_entry_by_entry() {
    let setup = Setup::new();
    std::fs::write(
        setup.directory.path().join("mix.m3u8"),
        "#EXTM3U\n#EXTINF:1,First\nhalf-second.sxpcm\nhalf-second.sxpcm\n",
    )
    .unwrap();

    let transport = setup.run(&["mix.m3u8"], "play\n", "stopped entry=2");

    assert_eq!(
        transport[3..],
        [
            "playing entry=1 duration=0.50 seekable=true",
            "playing entry=2 duration=0.50 seekable=true",
            "stopped entry=2 duration=unknown seekable=false",
        ]
    );
}

// nornheim: SOFT-38/AC4
#[test]
fn version_names_the_commit_the_player_was_built_from() {
    // The commit as the build was told it, or as git has it here.
    let commit = option_env!("SOFTAUX_BUILD_COMMIT")
        .map(str::to_owned)
        .or_else(|| {
            let output = Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .output()
                .ok()?;
            output
                .status
                .success()
                .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        })
        .unwrap_or_else(|| "unknown".to_owned());

    let output = Command::new(env!("CARGO_BIN_EXE_softaux-player"))
        .arg("--version")
        .output()
        .unwrap();

    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        format!("softaux-player {} ({commit})", env!("CARGO_PKG_VERSION"))
    );
}
