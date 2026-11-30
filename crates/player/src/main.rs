//! Softaux Audio Player: the application binary.
//!
//! Until the user interface exists, the player runs without one:
//!
//! ```text
//! softaux-player --headless [--no-sound] [--bundled-plugins DIR]
//!                [--plugins DIR] [--cache DIR] [--config DIR] FILE...
//! ```
//!
//! and takes commands on standard input; see the `headless` module.

use std::path::PathBuf;
use std::process::ExitCode;

use softaux_platform::directories::AppDirectories;
use softaux_player::headless::{self, Options};
use softaux_player::plugins::PluginPaths;

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let mut headless = false;
    let mut no_sound = false;
    let mut bundled = None;
    let mut installed = None;
    let mut cache = None;
    let mut config = None;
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
            "--version" => {
                println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            file => files.push(PathBuf::from(file)),
        }
    }

    if !headless {
        eprintln!(
            "{} {}: there is no user interface yet. Run with --headless.",
            env!("CARGO_PKG_NAME"),
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::FAILURE;
    }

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
    let (installed, cache, config) = match (installed, cache, config) {
        (Ok(installed), Ok(cache), Ok(config)) => (installed, cache, config),
        (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };

    let options = Options {
        plugins: PluginPaths {
            bundled,
            installed,
            cache,
        },
        config,
        no_sound,
        files,
    };
    match headless::run(options, std::io::stdin().lock(), std::io::stdout()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("the player could not start: {error}");
            ExitCode::FAILURE
        }
    }
}
