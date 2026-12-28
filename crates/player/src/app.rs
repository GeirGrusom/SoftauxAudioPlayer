//! The player with its window.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::thread;
use std::time::Duration;

use slint::ComponentHandle;
use slint::wgpu_30::WGPUConfiguration;
#[cfg(target_os = "windows")]
use slint::winit_030::WinitWindowAccessor;
#[cfg(target_os = "windows")]
use softaux_platform::media_integration;
use softaux_playback_core::control::Message;
#[cfg(target_os = "windows")]
use softaux_playback_core::media::MediaBridge;
use softaux_playback_core::state::{Change, PlayState, State};
use softaux_plugin_host::bindings::types::TrackInfo;
use softaux_plugin_host::diagnostics::Diagnostics;
use softaux_plugin_host::host_state::LogLevel;
use softaux_plugin_host::package::PACKAGE_EXTENSION;
use softaux_ui_shell::shell::{
    Dialog, DialogResult, Dialogs, NoVisualization, PluginDiagnostics, Shell, ShellParts,
    VisualizationPort,
};
use softaux_visualization_host::gpu::{virtual_features, virtual_limits};
use softaux_visualization_host::host;
use softaux_visualization_host::target::SurfaceSize;

use crate::startup::{self, Discovery, Options, Started};

thread_local! {
    /// The window, where what other threads bring to the main thread finds
    /// it. It is not `Send`, so it cannot travel with them.
    static SHELL: RefCell<Option<Rc<Shell>>> = const { RefCell::new(None) };
}

/// Takes a picture of the window after a while and closes it: a way to see
/// the window from a script.
pub struct Snapshot {
    pub file: PathBuf,
    pub after: Duration,
}

/// The GPU device the window is drawn with and visualizers draw on. The
/// application makes it, with the limits and features of the virtual
/// device plugins see, and hands it to Slint.
fn shared_device() -> Option<(wgpu::Instance, wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .ok()?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("softaux"),
        required_features: virtual_features(),
        required_limits: virtual_limits(),
        ..Default::default()
    }))
    .ok()?;
    // An error of the device that nothing captures is printed, where wgpu
    // would otherwise end the process. Whatever goes wrong with drawing, the
    // music is not to stop for it.
    device.on_uncaptured_error(std::sync::Arc::new(|error| {
        eprintln!("softaux-player: the GPU device reports an error: {error}");
    }));
    // One reference to the device and one to its queue are never given up.
    // Slint keeps the last of them in the main thread's local storage, and
    // dropping a wgpu queue there, as the thread ends, panics in a debug
    // build: wgpu's lock tracing uses thread-local storage of its own, which
    // is gone by then. Kept alive to the end of the process, they are never
    // dropped there.
    std::mem::forget((device.clone(), queue.clone()));
    Some((instance, adapter, device, queue))
}

/// The platform's own file dialogs. Each is shown from a thread of its
/// own, so that the window goes on drawing while it is open, and what the
/// listener chose is brought back to the main thread.
struct PlatformDialogs;

impl Dialogs for PlatformDialogs {
    fn ask(&self, dialog: Dialog) {
        let _ = thread::Builder::new().name("dialog".into()).spawn(move || {
            let playlists = ["m3u8", "m3u", "pls"];
            let result = match dialog {
                Dialog::OpenFiles { extensions } => {
                    let mut chooser = rfd::FileDialog::new();
                    if !extensions.is_empty() {
                        chooser = chooser.add_filter("Audio", &extensions);
                    }
                    chooser.pick_files().map(DialogResult::Files)
                }
                Dialog::ChooseFolder => rfd::FileDialog::new()
                    .pick_folder()
                    .map(DialogResult::Folder),
                Dialog::ChooseMusicFolder => rfd::FileDialog::new()
                    .pick_folder()
                    .map(DialogResult::MusicFolder),
                Dialog::OpenPlugin => rfd::FileDialog::new()
                    .add_filter("Plugins", &[PACKAGE_EXTENSION])
                    .pick_file()
                    .map(DialogResult::Plugin),
                Dialog::OpenPlaylist => rfd::FileDialog::new()
                    .add_filter("Playlists", &playlists)
                    .pick_file()
                    .map(DialogResult::PlaylistToOpen),
                Dialog::SavePlaylist { suggested } => rfd::FileDialog::new()
                    .add_filter("Playlists", &["m3u8"])
                    .set_file_name(format!("{suggested}.m3u8"))
                    .save_file()
                    .map(DialogResult::PlaylistToSave),
            };
            // A dialog that was cancelled gives nothing.
            if let Some(result) = result {
                let _ = slint::invoke_from_event_loop(move || {
                    SHELL.with_borrow(|shell| {
                        if let Some(shell) = shell {
                            shell.dialog_result(result);
                        }
                    });
                });
            }
        });
    }
}

/// A plugin instance's figures as the plugin details show them.
fn figures(diagnostics: &Diagnostics) -> PluginDiagnostics {
    let snapshot = diagnostics.snapshot();
    PluginDiagnostics {
        calls: snapshot.calls,
        average: snapshot.average,
        worst: snapshot.worst,
        memory_bytes: snapshot.memory_bytes,
        overruns: snapshot.overruns,
        invalid_frames: snapshot.invalid_frames,
        failure: snapshot.failure.map(|failure| failure.to_string()),
        log: diagnostics
            .log_lines()
            .into_iter()
            .map(|line| {
                let level = match line.level {
                    LogLevel::Debug => "debug",
                    LogLevel::Info => "info",
                    LogLevel::Warning => "warning",
                    LogLevel::Error => "error",
                };
                (level.to_owned(), line.message)
            })
            .collect(),
        dropped_log_lines: snapshot.dropped_log_lines,
    }
}

/// The Visualization Host as the window sees it.
struct HostPort {
    commands: Sender<host::Command>,
    returns: Sender<wgpu::Texture>,
}

impl VisualizationPort for HostPort {
    fn surface(&self, surface: Option<SurfaceSize>) {
        let _ = self.commands.send(host::Command::Surface(surface));
    }

    fn visible(&self, visible: bool) {
        let _ = self.commands.send(host::Command::Visible(visible));
    }

    fn give_back(&self, texture: wgpu::Texture) {
        let _ = self.returns.send(texture);
    }
}

/// Tells the Visualization Host what playback is doing: whether it plays,
/// where it is, and when another track becomes current.
fn feed_playback(changes: Receiver<Change>, commands: Sender<host::Command>) {
    let _ = thread::Builder::new()
        .name("to-visualizer".into())
        .spawn(move || {
            let mut state = State::default();
            let mut current = None;
            for change in changes {
                let about_playback = matches!(change, Change::Everything(_) | Change::Transport(_));
                state.apply(&change);
                if !about_playback {
                    continue;
                }
                let transport = &state.transport;
                let told = commands.send(host::Command::Playback {
                    playing: transport.state == PlayState::Playing,
                    position: transport.position,
                });
                if told.is_err() {
                    return;
                }
                if transport.current != current {
                    current = transport.current;
                    let _ = commands.send(host::Command::TrackChanged(track_info(&state)));
                }
            }
        });
}

/// What a visualizer is told of the current track. Until tags reach
/// here, a track is known by its file.
fn track_info(state: &State) -> TrackInfo {
    let transport = &state.transport;
    let entry = transport.current.and_then(|entry| state.queue.entry(entry));
    TrackInfo {
        title: entry.and_then(|entry| {
            entry
                .track
                .path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        }),
        artist: None,
        album: None,
        duration_seconds: transport.duration.map(|length| length.as_secs_f64()),
    }
}

/// Brings what arrives on another thread to the window, on the main thread.
fn forward<T: Send + 'static>(arrivals: Receiver<T>, hand_over: fn(&Shell, T)) {
    let _ = thread::Builder::new()
        .name("to-window".into())
        .spawn(move || {
            for arrival in arrivals {
                let brought = slint::invoke_from_event_loop(move || {
                    SHELL.with_borrow(|shell| {
                        if let Some(shell) = shell {
                            hand_over(shell, arrival);
                        }
                    });
                });
                // The event loop has ended.
                if brought.is_err() {
                    return;
                }
            }
        });
}

/// Opens the window and runs until it is closed. The window is there
/// before the plugins have been looked for or any tag has been read. With
/// `controls_page` it shows the page of every control in place of its panes,
/// and with `credits` the credits window is open from the start.
pub fn run(
    options: Options,
    snapshot: Option<Snapshot>,
    controls_page: bool,
    credits: bool,
) -> Result<(), String> {
    let text = |error: slint::PlatformError| error.to_string();
    // Without a GPU the window is drawn another way, and there are no
    // visualizations.
    let mut gpu = None;
    if let Some((instance, adapter, device, queue)) = shared_device() {
        let shared = (device.clone(), queue.clone());
        let selected = slint::BackendSelector::new()
            .require_wgpu_30(WGPUConfiguration::Manual {
                instance,
                adapter,
                device,
                queue,
            })
            .select();
        match selected {
            Ok(()) => gpu = Some(shared),
            Err(error) => {
                eprintln!("the window is drawn without the shared GPU device: {error}");
            }
        }
    }

    let playlists_folder = options.playlists.clone();
    // Where the files view starts: the listener's music, or else home.
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let music_folder = home
        .as_ref()
        .map(|home| home.join("Music"))
        .filter(|music| music.is_dir())
        .or(home)
        .unwrap_or_else(|| "/".into());
    let Started {
        visualization,
        control,
        library,
        library_events,
        runtime,
        media_identity: _media_identity,
        ..
    } = startup::start(options, Discovery::InBackground, true, gpu, cfg!(windows))?;
    let mut host = None;
    let mut frames = None;
    let mut visualizations: Box<dyn VisualizationPort> = Box::new(NoVisualization);
    if let Some(visualization) = visualization {
        if let Some(commands) = visualization.host.sender() {
            feed_playback(control.subscribe(), commands.clone());
            visualizations = Box::new(HostPort {
                commands,
                returns: visualization.returns,
            });
        }
        frames = Some(visualization.frames);
        host = Some(visualization.host);
    }

    let commands = control.sender();
    let shell = Rc::new(
        Shell::new(ShellParts {
            commands: Box::new(move |command| {
                let _ = commands.send(Message::Command(command));
            }),
            library: Box::new(Arc::clone(&library)),
            dialogs: Box::new(PlatformDialogs),
            music_folder,
            playlists_folder,
            visualizations,
            diagnostics: Box::new(move |plugin| {
                runtime.diagnostics_of(plugin).map(|found| figures(&found))
            }),
        })
        .map_err(text)?,
    );
    if controls_page {
        shell.show_controls_page();
    }
    SHELL.set(Some(Rc::clone(&shell)));
    #[cfg(target_os = "windows")]
    if let Some(identity) = _media_identity {
        let shell = Rc::clone(&shell);
        let messages = control.sender();
        let changes = control.subscribe();
        let spawned = slint::spawn_local(async move {
            // Slint creates the native window when the event loop first runs.
            // Wait for that exact window rather than using a foreground HWND.
            let window = match shell.window().window().winit_window().await {
                Ok(window) => window,
                Err(error) => {
                    eprintln!("the desktop's media integration could not be reached: {error}");
                    return;
                }
            };
            let bridge = MediaBridge::start(
                messages,
                changes,
                move |on_command| {
                    let dispatch = Arc::new(|call: media_integration::WindowCall| {
                        slint::invoke_from_event_loop(call).map_err(|error| {
                            media_integration::MediaError::Unavailable(error.to_string())
                        })
                    });
                    media_integration::start_for_window(
                        identity,
                        on_command,
                        window.as_ref(),
                        dispatch,
                    )
                },
                |_| {},
            );
            if let Err(error) = bridge {
                eprintln!("{error}");
            }
        });
        if let Err(error) = spawned {
            eprintln!("the desktop's media integration could not be started: {error}");
        }
    }
    forward(control.subscribe(), |shell, change| shell.apply(&change));
    forward(library_events, Shell::library_event);
    if let Some(frames) = frames {
        forward(frames, Shell::frame);
    }

    if credits {
        shell.show_credits();
    }

    if let Some(snapshot) = snapshot {
        let shell = Rc::downgrade(&shell);
        slint::Timer::single_shot(snapshot.after, move || {
            // The credits window when it is open, or else the main one.
            let pixels = shell.upgrade().map(|shell| match shell.credits_window() {
                Some(credits) => credits.window().take_snapshot(),
                None => shell.window().window().take_snapshot(),
            });
            if let Some(Ok(pixels)) = pixels {
                let saved = image::save_buffer(
                    &snapshot.file,
                    pixels.as_bytes(),
                    pixels.width(),
                    pixels.height(),
                    image::ColorType::Rgba8,
                );
                if let Err(error) = saved {
                    eprintln!("the picture of the window could not be saved: {error}");
                }
            }
            let _ = slint::quit_event_loop();
        });
    }

    let result = shell.run().map_err(text);
    #[cfg(target_os = "windows")]
    media_integration::close_window_resources();
    SHELL.set(None);
    drop(shell);
    // The visualization thread ends, and its visualizer with it.
    drop(host);
    // Closing the player: playback pauses and the state is saved.
    drop(control);
    result
}
