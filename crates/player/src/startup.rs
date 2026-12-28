//! Putting the player together: what the windowed and the headless player
//! have in common.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use softaux_audio_engine::engine::{Engine, EngineConfig};
use softaux_audio_engine::output_device::IDLE_CLOSE;
use softaux_audio_engine::render::DEFAULT_BLOCK_FRAMES;
use softaux_library::loudness::Adjustments;
use softaux_library::measure::{AudioSource, DecoderAudio};
use softaux_library::service::{Library, LibraryEvent};
use softaux_library::tags::{DecoderParams, DecoderTags, TagSource};
use softaux_platform::audio_device::{
    DeviceChoice, Recording, default_host, null_host, recording_host,
};
use softaux_platform::single_instance::{InstanceListener, Listening};
use softaux_platform::{desktop_entry, media_integration};
use softaux_playback_core::control::{Control, Message, Parts};
use softaux_playback_core::core::{Command, Place};
use softaux_playback_core::media::MediaBridge;
use softaux_playback_core::persist::{self, FileStore};
use softaux_playback_core::state::Plugins;
use softaux_plugin_host::compile::CompileWorkers;
use softaux_plugin_host::decoders::Decoders;
use softaux_plugin_host::engine as wasm_engine;
use softaux_plugin_host::sandbox::PluginRuntime;
use softaux_visualization_host::gpu;
use softaux_visualization_host::host::VisualizationHost;
use softaux_visualization_host::target::Frame;

use crate::adapter::{DecoderValues, EngineAdapter, PluginSetup, VisualizationLink};
use crate::desktop;
use crate::plugins::{self, PluginPaths, Scan};
use crate::resolver::{self, LibraryAdapter};

pub struct Options {
    pub plugins: PluginPaths,
    /// Where the state is saved, and loaded from at start.
    pub config: PathBuf,
    /// Where the player's own playlists are kept.
    pub playlists: PathBuf,
    /// The file the library's database is.
    pub library: PathBuf,
    /// Play to nobody, at a device's pace.
    pub no_sound: bool,
    /// Play to a device that keeps what it takes, for tests of the whole
    /// player to read what would have been heard.
    pub recording: Option<Recording>,
    /// Take part in the desktop: media keys and now-playing panel, and the
    /// desktop entry.
    pub desktop: bool,
    /// This is the first instance, and listens here for the files of later
    /// starts.
    pub instance: Option<InstanceListener>,
    pub files: Vec<PathBuf>,
}

/// When the plugin directories are looked through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Discovery {
    /// Before anything else, so that the decoders are there from the first
    /// command on.
    First,
    /// In the background, so that the window can open with the saved queue
    /// before the plugins have been found. What is to be played waits.
    InBackground,
}

/// The running player, without a user interface. Dropping it closes the
/// player: playback pauses and the state is saved.
pub struct Started {
    /// The workers that load plugins' code, for their counts of where the
    /// code came from.
    pub code: Arc<CompileWorkers>,
    /// The Visualization Host and what comes out of it, where the player
    /// has a GPU device.
    pub visualization: Option<Visualization>,
    pub control: Control,
    pub library: Arc<Library>,
    /// The Library's answers that are for the user interface.
    pub library_events: Receiver<LibraryEvent>,
    pub runtime: Arc<PluginRuntime>,
    /// The identity to use when a windowed platform starts media integration
    /// after its native window has been created.
    pub media_identity: Option<media_integration::Identity>,
    _listening: Option<Listening>,
}

/// The Visualization Host with the ends of it the window holds.
pub struct Visualization {
    pub host: VisualizationHost,
    pub frames: Receiver<Frame>,
    pub returns: Sender<wgpu::Texture>,
}

/// Starts the engine, the Library and Playback Core, and takes part in the
/// desktop when asked to. With `play_files`, the files named at the start
/// are played, not only queued. When `defer_media` is true, the caller starts
/// media integration later with the identity in [`Started::media_identity`].
pub fn start(
    mut options: Options,
    discovery: Discovery,
    play_files: bool,
    gpu: Option<(wgpu::Device, wgpu::Queue)>,
    defer_media: bool,
) -> Result<Started, String> {
    let text = |error: wasmtime::Error| error.to_string();
    let runtime = Arc::new(
        PluginRuntime::with_visualizer_imports(
            wasm_engine::new().map_err(text)?,
            &gpu::add_to_linker,
        )
        .map_err(text)?,
    );
    let workers = plugins::compile_workers(&runtime, &options.plugins);
    let code = Arc::clone(&workers);
    // Visualizers draw on the device the window is drawn with.
    let (visualization, link) = match gpu {
        Some((device, queue)) => {
            let (host, channels) = VisualizationHost::start(Arc::clone(&runtime), device, queue);
            let link = host.sender().map(|commands| VisualizationLink {
                commands,
                events: channels.events,
            });
            let visualization = Visualization {
                host,
                frames: channels.frames,
                returns: channels.returns,
            };
            (Some(visualization), link)
        }
        None => (None, None),
    };
    let (found, installed, decoders) = match discovery {
        Discovery::First => {
            let Scan {
                plugins,
                installed,
                decoders,
            } = plugins::scan(&options.plugins, &workers);
            (plugins, installed, decoders)
        }
        Discovery::InBackground => (
            Plugins::default(),
            Default::default(),
            Decoders::new(Vec::new()),
        ),
    };
    let mime_types: Vec<String> = found
        .installed
        .iter()
        .flat_map(|plugin| plugin.media_types.iter().cloned())
        .collect();
    let decoders = Arc::new(RwLock::new(decoders));
    let decoder_values: DecoderValues = Arc::default();
    let params_from = |values: &DecoderValues| -> DecoderParams {
        let values = Arc::clone(values);
        Arc::new(move |id| {
            values
                .read()
                .ok()
                .and_then(|values| values.get(id).cloned())
                .unwrap_or_default()
        })
    };
    let (saved, unreadable) = persist::load(&options.config);
    // The engine starts on the device and with the buffer the listener
    // chose.
    let audio = saved
        .settings
        .as_ref()
        .map(|settings| settings.audio.clone())
        .unwrap_or_default();

    let (started, start_result) = mpsc::channel();
    let (interface_events, library_events) = mpsc::channel();
    let control = {
        let runtime = Arc::clone(&runtime);
        let paths = options.plugins.clone();
        let config = options.config.clone();
        let playlists = options.playlists.clone();
        let library_database = options.library.clone();
        let no_sound = options.no_sound;
        let recording = options.recording.take();
        let tag_params = params_from(&decoder_values);
        let decoder_params = params_from(&decoder_values);
        Control::spawn(move |answers| {
            let engine_config = |host| EngineConfig {
                host,
                device: audio
                    .device
                    .clone()
                    .map_or(DeviceChoice::Default, DeviceChoice::Id),
                idle_close: IDLE_CLOSE,
                runtime: Arc::clone(&runtime),
                decoders: Arc::clone(&decoders),
                decoder_params: Arc::clone(&decoder_params),
                volume: 1.0,
                rendered_buffer: Duration::from_millis(u64::from(audio.buffer_ms)),
                block_frames: DEFAULT_BLOCK_FRAMES,
            };
            let host = if let Some(recording) = recording {
                recording_host(recording)
            } else if no_sound {
                null_host()
            } else {
                default_host()
            };
            // A machine without an audio output still gets its player: it
            // runs without sound and says so.
            let mut no_output = None;
            let engine = Engine::start(engine_config(host)).or_else(|error| {
                no_output = Some(error.to_string());
                Engine::start(engine_config(null_host()))
            });
            let engine = match engine {
                Ok(engine) => engine,
                Err(error) => {
                    let _ = started.send(Err(error.to_string()));
                    return None;
                }
            };
            let tags: Arc<dyn TagSource> = Arc::new(DecoderTags {
                runtime: Arc::clone(&runtime),
                decoders: Arc::clone(&decoders),
                params: Arc::clone(&tag_params),
            });
            let adjustments = Arc::new(Adjustments::new(
                Arc::clone(&tags),
                library_database.clone(),
            ));
            let measured_audio: Arc<dyn AudioSource> = Arc::new(DecoderAudio {
                runtime: Arc::clone(&runtime),
                decoders: Arc::clone(&decoders),
                params: tag_params,
            });
            let library = Arc::new(Library::start(
                resolver::extensions_of(Arc::clone(&decoders)),
                Arc::clone(&tags),
                measured_audio,
                playlists,
                library_database,
                resolver::to_control_and_interface(answers, interface_events),
            ));
            let _ = started.send(Ok(Arc::clone(&library)));
            let setup = PluginSetup {
                runtime,
                paths,
                workers,
                decoders,
                decoder_values,
                installed,
                plugins: found,
                block_frames: DEFAULT_BLOCK_FRAMES,
                visualization: link,
                no_output,
                audio,
                adjustments,
                scan_pending: discovery == Discovery::InBackground,
            };
            Some(Parts {
                engine: EngineAdapter::new(engine, setup),
                library: LibraryAdapter::new(library),
                store: Box::new(FileStore::start(config)),
                saved,
                unreadable,
                wait_for_plugins: discovery == Discovery::InBackground,
            })
        })
    };
    let library = start_result
        .recv()
        .map_err(|_| "the control thread did not start".to_owned())??;

    // Files a later start is given are queued here, and the first is played.
    let listening = options.instance.take().map(|listener| {
        let messages = control.sender();
        listener.listen(move |files| {
            let _ = messages.send(Message::Command(Command::Add {
                sources: files,
                place: Place::End,
                play: true,
            }));
        })
    });
    let mut media_identity = None;
    if options.desktop {
        let identity = desktop::identity(mime_types);
        if defer_media {
            media_identity = Some(identity);
        } else {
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
        }
        if let (Some(directory), Ok(executable)) = (
            desktop_entry::applications_directory(),
            std::env::current_exe(),
        ) {
            desktop::keep_entry(control.subscribe(), directory, executable);
        }
    }

    // Files and folders named on the command line go into the queue.
    control.command(Command::Add {
        sources: std::mem::take(&mut options.files),
        place: Place::End,
        play: play_files,
    });

    Ok(Started {
        code,
        visualization,
        control,
        library,
        library_events,
        runtime,
        media_identity,
        _listening: listening,
    })
}
