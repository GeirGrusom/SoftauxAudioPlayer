//! The player without a user interface: commands in on standard input, state
//! out on standard output. The state is saved when it closes and restored
//! when it starts, as with a user interface. It exists to drive playback end to end from a
//! terminal or a script.
//!
//! Commands, one per line: `play`, `pause`, `toggle`, `stop`, `next`,
//! `previous`, `seek SECONDS`, `entry NUMBER`, `remove NUMBER`, `clear`,
//! `shuffle on|off`, `repeat off|all|one`, `volume 0..1`, `mute`, `unmute`,
//! `slot add PLUGIN`, `slot remove SLOT`, `slot bypass SLOT on|off`,
//! `slot enable SLOT`, `param SLOT PARAM VALUE`, `install PACKAGE`,
//! `uninstall PLUGIN`, `quit`.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use softaux_audio_engine::engine::{Engine, EngineConfig};
use softaux_audio_engine::output::DEFAULT_BUFFER;
use softaux_audio_engine::output_device::IDLE_CLOSE;
use softaux_audio_engine::render::DEFAULT_BLOCK_FRAMES;
use softaux_library::service::Library;
use softaux_library::tags::{DecoderParams, DecoderTags};
use softaux_platform::audio_device::{DeviceChoice, default_host, null_host};
use softaux_platform::single_instance::InstanceListener;
use softaux_platform::{desktop_entry, media_integration};
use softaux_playback_core::control::{Control, Message, Parts};
use softaux_playback_core::core::{Command, Place, PluginCommand, Target};
use softaux_playback_core::media::MediaBridge;
use softaux_playback_core::persist::{self, FileStore};
use softaux_playback_core::state::{
    ChainSlot, Change, EntryId, ParamValue, Repeat, SlotId, SlotStatus, Transport,
};
use softaux_plugin_host::engine as wasm_engine;
use softaux_plugin_host::sandbox::PluginRuntime;

use crate::adapter::{DecoderValues, EngineAdapter, PluginSetup};
use crate::desktop;
use crate::plugins::{self, PluginPaths, Scan};
use crate::resolver::{self, LibraryAdapter};

pub struct Options {
    pub plugins: PluginPaths,
    /// Where the state is saved, and loaded from at start.
    pub config: PathBuf,
    /// Where the player's own playlists are kept.
    pub playlists: PathBuf,
    /// Play to nobody, at a device's pace.
    pub no_sound: bool,
    /// Take part in the desktop: media keys and now-playing panel, and the
    /// desktop entry.
    pub desktop: bool,
    /// This is the first instance, and listens here for the files of later
    /// starts.
    pub instance: Option<InstanceListener>,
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
        ("slot", Some("add")) => Command::Plugin(PluginCommand::AddSlot {
            plugin: words.next()?.to_owned(),
            at: None,
        }),
        ("slot", Some("remove")) => Command::Plugin(PluginCommand::RemoveSlot(SlotId(
            words.next()?.parse().ok()?,
        ))),
        ("slot", Some("enable")) => Command::Plugin(PluginCommand::EnableSlot(SlotId(
            words.next()?.parse().ok()?,
        ))),
        ("slot", Some("bypass")) => Command::Plugin(PluginCommand::SetBypassed {
            slot: SlotId(words.next()?.parse().ok()?),
            bypassed: words.next()? == "on",
        }),
        ("param", Some(slot)) => {
            let param = words.next()?.to_owned();
            let text = words.next()?;
            // A number with a point is a float, one without an integer.
            let value = if let Ok(toggle) = text.parse::<bool>() {
                ParamValue::Toggle(toggle)
            } else if text.contains('.') {
                ParamValue::Number(text.parse().ok()?)
            } else {
                ParamValue::Integer(text.parse().ok()?)
            };
            Command::Plugin(PluginCommand::SetParam {
                target: Target::Slot(SlotId(slot.parse().ok()?)),
                param,
                value,
            })
        }
        ("install", Some(package)) => Command::Plugin(PluginCommand::Install(package.into())),
        ("uninstall", Some(plugin)) => Command::Plugin(PluginCommand::Remove(plugin.to_owned())),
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

/// One line saying what the chain holds.
fn describe_chain(chain: &[ChainSlot]) -> String {
    let slots: Vec<String> = chain
        .iter()
        .map(|slot| {
            let status = match &slot.status {
                SlotStatus::Preparing => "preparing".to_owned(),
                SlotStatus::Active => "active".to_owned(),
                SlotStatus::Bypassed => "bypassed".to_owned(),
                SlotStatus::SwitchedOff(reason) => format!("off({reason})"),
                SlotStatus::Missing => "missing".to_owned(),
            };
            let params: Vec<String> = slot
                .params
                .iter()
                .map(|(id, value)| match value {
                    ParamValue::Number(number) => format!("{id}={number}"),
                    ParamValue::Integer(integer) => format!("{id}={integer}"),
                    ParamValue::Toggle(toggle) => format!("{id}={toggle}"),
                    ParamValue::Choice(choice) => format!("{id}=#{choice}"),
                })
                .collect();
            format!(
                "{}:{}[{}]={status}",
                slot.id.0,
                slot.plugin,
                params.join(",")
            )
        })
        .collect();
    slots.join(" ")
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
    let workers = plugins::compile_workers(&runtime, &options.plugins);
    // The plugins are found before anything can be played, so that the
    // decoders are there for the first track.
    let Scan {
        plugins: found,
        installed,
        decoders,
    } = plugins::scan(&options.plugins, &workers);
    let mime_types: Vec<String> = found
        .installed
        .iter()
        .flat_map(|plugin| plugin.media_types.iter().cloned())
        .collect();
    let decoders = Arc::new(RwLock::new(decoders));
    let decoder_values: DecoderValues = Arc::default();
    let no_sound = options.no_sound;
    let paths = options.plugins.clone();
    let config = options.config.clone();
    let playlists = options.playlists.clone();
    let (saved, unreadable) = persist::load(&config);

    let (started, start_result) = std::sync::mpsc::channel();
    let library_decoders = Arc::clone(&decoders);
    let library_runtime = Arc::clone(&runtime);
    let tag_values = Arc::clone(&decoder_values);
    let tag_params: DecoderParams = Arc::new(move |id| {
        tag_values
            .read()
            .ok()
            .and_then(|values| values.get(id).cloned())
            .unwrap_or_default()
    });
    let control = Control::spawn(move |answers| {
        let values = Arc::clone(&decoder_values);
        let engine = Engine::start(EngineConfig {
            host: if no_sound {
                null_host()
            } else {
                default_host()
            },
            device: DeviceChoice::Default,
            idle_close: IDLE_CLOSE,
            runtime: Arc::clone(&runtime),
            decoders: Arc::clone(&decoders),
            decoder_params: Arc::new(move |id| {
                values
                    .read()
                    .ok()
                    .and_then(|values| values.get(id).cloned())
                    .unwrap_or_default()
            }),
            volume: 1.0,
            rendered_buffer: DEFAULT_BUFFER,
            block_frames: DEFAULT_BLOCK_FRAMES,
        });
        match engine {
            Ok(engine) => {
                let _ = started.send(Ok(()));
                let setup = PluginSetup {
                    runtime,
                    paths,
                    workers,
                    decoders,
                    decoder_values,
                    installed,
                    plugins: found,
                    block_frames: DEFAULT_BLOCK_FRAMES,
                };
                Some(Parts {
                    engine: EngineAdapter::new(engine, setup),
                    library: LibraryAdapter::new(Arc::new(Library::start(
                        resolver::extensions_of(Arc::clone(&library_decoders)),
                        Arc::new(DecoderTags {
                            runtime: library_runtime,
                            decoders: library_decoders,
                            params: tag_params,
                        }),
                        playlists,
                        resolver::to_control(answers),
                    ))),
                    store: Box::new(FileStore::start(config)),
                    saved,
                    unreadable,
                })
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

    // Files a later start is given are queued here, and the first is played.
    let _listening = options.instance.map(|listener| {
        let messages = control.sender();
        listener.listen(move |files| {
            let _ = messages.send(Message::Command(Command::Add {
                sources: files,
                place: Place::End,
                play: true,
            }));
        })
    });
    if options.desktop {
        let identity = desktop::identity(mime_types);
        // The media keys are a convenience: without them the player plays.
        let bridge = MediaBridge::start(
            control.sender(),
            control.subscribe(),
            |on_command| media_integration::start(identity, on_command),
            |_| {},
        );
        if let Err(error) = bridge {
            eprintln!("{error}");
        }
        if let (Some(directory), Ok(executable)) = (
            desktop_entry::applications_directory(),
            std::env::current_exe(),
        ) {
            desktop::keep_entry(control.subscribe(), directory, executable);
        }
    }

    // State changes are printed as they arrive, by a thread of their own.
    let changes = control.subscribe();
    let printer = std::thread::spawn(move || {
        let mut last = None;
        for change in changes {
            let line = match change {
                Change::Everything(state) => {
                    let ids: Vec<&str> = state
                        .plugins
                        .installed
                        .iter()
                        .map(|plugin| plugin.id.as_str())
                        .collect();
                    let _ = writeln!(output, "plugins: {}", ids.join(" "));
                    Some(describe(&state.transport))
                }
                Change::Transport(transport) => Some(describe(&transport)),
                Change::Notice(notice) => {
                    let _ = writeln!(output, "notice: {notice:?}");
                    let _ = output.flush();
                    None
                }
                Change::Chain(chain) => {
                    let _ = writeln!(output, "chain: {}", describe_chain(&chain));
                    let _ = output.flush();
                    None
                }
                Change::Plugins(plugins) => {
                    let ids: Vec<&str> = plugins
                        .installed
                        .iter()
                        .map(|plugin| plugin.id.as_str())
                        .collect();
                    let _ = writeln!(output, "plugins: {}", ids.join(" "));
                    let _ = output.flush();
                    None
                }
                Change::Queue(_)
                | Change::Output(_)
                | Change::Visualizer(_)
                | Change::Decoders(_)
                | Change::Presets(_) => None,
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
