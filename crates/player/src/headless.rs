//! The player without a user interface: commands in on standard input, state
//! out on standard output. It exists to drive playback end to end from a
//! terminal or a script.
//!
//! Commands, one per line: `play`, `pause`, `toggle`, `stop`, `next`,
//! `previous`, `seek SECONDS`, `entry NUMBER`, `remove NUMBER`, `clear`,
//! `shuffle on|off`, `repeat off|all|one`, `volume 0..1`, `mute`, `unmute`,
//! `quit`.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use softaux_audio_engine::engine::{Engine, EngineConfig};
use softaux_audio_engine::output::DEFAULT_BUFFER;
use softaux_audio_engine::output_device::IDLE_CLOSE;
use softaux_audio_engine::render::DEFAULT_BLOCK_FRAMES;
use softaux_platform::audio_device::{DeviceChoice, default_host, null_host};
use softaux_playback_core::control::Control;
use softaux_playback_core::core::{Command, Place};
use softaux_playback_core::state::{Change, EntryId, Repeat, Transport};
use softaux_plugin_host::engine as wasm_engine;
use softaux_plugin_host::params;
use softaux_plugin_host::sandbox::PluginRuntime;

use crate::engine_adapter::EngineAdapter;
use crate::plugins::{self, PluginPaths};
use crate::resolver::FileResolver;

pub struct Options {
    pub plugins: PluginPaths,
    /// Play to nobody, at a device's pace.
    pub no_sound: bool,
    pub files: Vec<PathBuf>,
}

fn describe(transport: &Transport) -> String {
    let entry = transport
        .current
        .map_or_else(|| "none".to_owned(), |entry| entry.0.to_string());
    let duration = transport.duration.map_or_else(
        || "unknown".to_owned(),
        |duration| format!("{:.2}", duration.as_secs_f64()),
    );
    format!(
        "{:?} entry={entry} duration={duration} seekable={}",
        transport.state, transport.seekable
    )
    .to_lowercase()
}

fn parse(line: &str) -> Option<Command> {
    let mut words = line.split_whitespace();
    let command = match (words.next()?, words.next()) {
        ("play", None) => Command::Play,
        ("pause", None) => Command::Pause,
        ("toggle", None) => Command::TogglePlay,
        ("stop", None) => Command::Stop,
        ("next", None) => Command::Next,
        ("previous", None) => Command::Previous,
        ("clear", None) => Command::Clear,
        ("shuffle", Some("on")) => Command::SetShuffle(true),
        ("shuffle", Some("off")) => Command::SetShuffle(false),
        ("repeat", Some("off")) => Command::SetRepeat(Repeat::Off),
        ("repeat", Some("all")) => Command::SetRepeat(Repeat::All),
        ("repeat", Some("one")) => Command::SetRepeat(Repeat::One),
        ("remove", Some(number)) => Command::Remove(vec![EntryId(number.parse().ok()?)]),
        ("mute", None) => Command::SetMuted(true),
        ("unmute", None) => Command::SetMuted(false),
        ("seek", Some(seconds)) => {
            Command::Seek(Duration::try_from_secs_f64(seconds.parse().ok()?).ok()?)
        }
        ("entry", Some(number)) => Command::PlayEntry(EntryId(number.parse().ok()?)),
        ("volume", Some(volume)) => Command::SetVolume(volume.parse().ok()?),
        _ => return None,
    };
    Some(command)
}

/// Runs until standard input ends or says `quit`. Returns an error message
/// when the player could not be started.
pub fn run(
    options: Options,
    input: impl BufRead,
    mut output: impl Write + Send + 'static,
) -> Result<(), String> {
    let runtime = Arc::new(
        PluginRuntime::new(wasm_engine::new().map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?,
    );
    let loaded = plugins::load(&runtime, &options.plugins);
    let extensions: Vec<String> = loaded
        .decoders
        .registry
        .supported_extensions()
        .into_keys()
        .collect();
    let _ = writeln!(output, "formats: {}", extensions.join(" "));

    // A decoder's parameters are at their defaults until plugin configuration
    // exists (SOFT-21).
    let defaults: std::collections::HashMap<String, _> = loaded
        .catalog
        .iter()
        .filter_map(|entry| match &entry.state {
            softaux_plugin_host::catalog::EntryState::Validated(plugin) => Some((
                plugin.manifest.id.clone(),
                params::defaults(&plugin.manifest),
            )),
            softaux_plugin_host::catalog::EntryState::Failed(_) => None,
        })
        .collect();
    let decoders = Arc::new(RwLock::new(loaded.decoders));
    let no_sound = options.no_sound;

    let (started, start_result) = std::sync::mpsc::channel();
    let control = Control::spawn(move |answers| {
        let engine = Engine::start(EngineConfig {
            host: if no_sound {
                null_host()
            } else {
                default_host()
            },
            device: DeviceChoice::Default,
            idle_close: IDLE_CLOSE,
            runtime,
            decoders,
            decoder_params: Arc::new(move |id| defaults.get(id).cloned().unwrap_or_default()),
            volume: 1.0,
            rendered_buffer: DEFAULT_BUFFER,
            block_frames: DEFAULT_BLOCK_FRAMES,
        });
        match engine {
            Ok(engine) => {
                let _ = started.send(Ok(()));
                Some((EngineAdapter::new(engine), FileResolver::start(answers)))
            }
            Err(error) => {
                let _ = started.send(Err(error.to_string()));
                None
            }
        }
    });
    start_result
        .recv()
        .map_err(|_| "the control thread did not start".to_owned())??;

    // State changes are printed as they arrive, by a thread of their own.
    let changes = control.subscribe();
    let printer = std::thread::spawn(move || {
        let mut last = None;
        for change in changes {
            let line = match change {
                Change::Everything(state) => Some(describe(&state.transport)),
                Change::Transport(transport) => Some(describe(&transport)),
                Change::Notice(notice) => {
                    let _ = writeln!(output, "notice: {notice:?}");
                    None
                }
                Change::Queue(_) | Change::Output(_) => None,
            };
            // The position moves all the time; only a change of state is news.
            if let Some(line) = line
                && last.as_ref() != Some(&line)
            {
                let _ = writeln!(output, "transport: {line}");
                let _ = output.flush();
                last = Some(line);
            }
        }
    });

    // Files and folders named on the command line make up the queue.
    control.command(Command::Add {
        sources: options.files,
        place: Place::End,
        play: false,
    });
    for line in input.lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line == "quit" {
            break;
        }
        if let Some(command) = parse(line) {
            control.command(command);
        }
    }
    drop(control);
    let _ = printer.join();
    Ok(())
}
