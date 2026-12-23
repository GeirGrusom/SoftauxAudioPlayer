//! Softaux Audio Player: the application binary.
//!
//! ```text
//! softaux-player [--headless] [--no-sound] [--no-desktop]
//!                [--bundled-plugins DIR] [--plugins DIR] [--cache DIR]
//!                [--config DIR] [--playlists DIR] [--library FILE]
//!                [--instance-socket PATH] [--controls-page] [--credits]
//!                FILE...
//! ```
//!
//! With `--headless` there is no window and the player takes commands on
//! standard input; see the `headless` module. `--snapshot FILE` saves a
//! picture of the window after a moment and closes it. `--controls-page`
//! shows every control the player draws, in every state, in place of the
//! panes: a page for judging the look. `--credits` opens the credits window
//! at the start, and a picture is then of that window.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use softaux_platform::directories::AppDirectories;
use softaux_platform::single_instance::{self, Claim};
use softaux_player::app::{self, Snapshot};
use softaux_player::desktop::APP_ID;
use softaux_player::headless;
use softaux_player::plugins::PluginPaths;
use softaux_player::startup::Options;
use softaux_plugin_host::layout::bundled_plugins_for;

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let mut headless = false;
    let mut no_sound = false;
    let mut bundled = None;
    let mut installed = None;
    let mut cache = None;
    let mut config = None;
    let mut playlists = None;
    let mut library = None;
    let mut desktop = true;
    let mut instance_socket = None;
    let mut snapshot = None;
    let mut controls_page = false;
    let mut credits = false;
    let mut files = Vec::new();
    while let Some(argument) = arguments.next() {
        let mut directory = |name: &str| -> Option<PathBuf> {
            let value = arguments.next().map(PathBuf::from);
            if value.is_none() {
                eprintln!("{name} needs a directory");
            }
            value
        };
        match argument.as_str() {
            "--headless" => headless = true,
            "--no-sound" => no_sound = true,
            "--bundled-plugins" => bundled = directory("--bundled-plugins"),
            "--plugins" => installed = directory("--plugins"),
            "--cache" => cache = directory("--cache"),
            "--config" => config = directory("--config"),
            "--playlists" => playlists = directory("--playlists"),
            "--library" => library = directory("--library"),
            "--no-desktop" => desktop = false,
            "--controls-page" => controls_page = true,
            "--credits" => credits = true,
            "--snapshot" => snapshot = directory("--snapshot"),
            "--instance-socket" => instance_socket = directory("--instance-socket"),
            "--version" => {
                println!(
                    "{} {} ({})",
                    env!("CARGO_PKG_NAME"),
                    env!("CARGO_PKG_VERSION"),
                    env!("SOFTAUX_COMMIT")
                );
                return ExitCode::SUCCESS;
            }
            file => files.push(PathBuf::from(file)),
        }
    }

    // If the player is already running, it is given the files and this
    // start is done.
    let socket = instance_socket.or_else(|| {
        desktop
            .then(|| single_instance::default_socket(APP_ID))
            .flatten()
    });
    let instance = match socket {
        Some(socket) => {
            // The running instance may have another working directory.
            let files: Vec<PathBuf> = files
                .iter()
                .map(|file| std::path::absolute(file).unwrap_or_else(|_| file.clone()))
                .collect();
            match single_instance::claim(&socket, &files) {
                Ok(Claim::Forwarded) => return ExitCode::SUCCESS,
                Ok(Claim::First(listener)) => Some(listener),
                Err(error) => {
                    eprintln!("could not look for a running player: {error}");
                    None
                }
            }
        }
        None => None,
    };

    // The per-user directories are needed only for what was not given.
    let directories = AppDirectories::for_current_user();
    let from_directories = |pick: fn(&AppDirectories) -> PathBuf| {
        directories
            .as_ref()
            .map(pick)
            .map_err(|error| format!("the player's directories could not be found: {error}"))
    };
    let installed =
        installed.map_or_else(|| from_directories(|dirs| dirs.data.join("plugins")), Ok);
    let cache = cache.map_or_else(|| from_directories(|dirs| dirs.cache.join("plugins")), Ok);
    let config = config.map_or_else(|| from_directories(|dirs| dirs.config.clone()), Ok);
    let playlists =
        playlists.map_or_else(|| from_directories(|dirs| dirs.data.join("playlists")), Ok);
    let library = library.map_or_else(
        || from_directories(|dirs| dirs.data.join(softaux_library::database::FILE_NAME)),
        Ok,
    );
    let (installed, cache, config, playlists, library) =
        match (installed, cache, config, playlists, library) {
            (Ok(installed), Ok(cache), Ok(config), Ok(playlists), Ok(library)) => {
                (installed, cache, config, playlists, library)
            }
            (Err(error), ..)
            | (_, Err(error), ..)
            | (_, _, Err(error), ..)
            | (_, _, _, Err(error), _)
            | (.., Err(error)) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        };

    // An installed player has its bundled plugins in the tree it is part
    // of, wherever that tree is.
    let bundled = bundled.or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|executable| bundled_plugins_for(&executable))
            .filter(|directory| directory.is_dir())
    });

    let options = Options {
        plugins: PluginPaths {
            bundled,
            installed,
            cache,
        },
        config,
        playlists,
        library,
        no_sound,
        recording: None,
        desktop,
        instance,
        files,
    };
    let result = if headless {
        headless::run(options, std::io::stdin().lock(), std::io::stdout())
    } else {
        app::run(
            options,
            snapshot.map(|file| Snapshot {
                file,
                after: Duration::from_millis(1500),
            }),
            controls_page,
            credits,
        )
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("the player could not start: {error}");
            ExitCode::FAILURE
        }
    }
}
