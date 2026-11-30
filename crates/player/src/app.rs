//! The player with its window.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::Duration;

use slint::ComponentHandle;
use slint::wgpu_30::WGPUConfiguration;
use softaux_playback_core::control::Message;
use softaux_ui_shell::shell::{Dialog, DialogResult, Dialogs, Shell, ShellParts};
use softaux_visualization_host::gpu::{virtual_features, virtual_limits};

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
/// before the plugins have been looked for or any tag has been read.
pub fn run(options: Options, snapshot: Option<Snapshot>) -> Result<(), String> {
    let text = |error: slint::PlatformError| error.to_string();
    // Without a GPU the window is drawn another way, and there are no
    // visualizations.
    if let Some((instance, adapter, device, queue)) = shared_device() {
        let selected = slint::BackendSelector::new()
            .require_wgpu_30(WGPUConfiguration::Manual {
                instance,
                adapter,
                device,
                queue,
            })
            .select();
        if let Err(error) = selected {
            eprintln!("the window is drawn without the shared GPU device: {error}");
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
        control,
        library,
        library_events,
        runtime: _runtime,
        ..
    } = startup::start(options, Discovery::InBackground, true)?;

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
        })
        .map_err(text)?,
    );
    SHELL.set(Some(Rc::clone(&shell)));
    forward(control.subscribe(), |shell, change| shell.apply(&change));
    forward(library_events, Shell::library_event);

    if let Some(snapshot) = snapshot {
        let window = shell.window().as_weak();
        slint::Timer::single_shot(snapshot.after, move || {
            if let Some(window) = window.upgrade()
                && let Ok(pixels) = window.window().take_snapshot()
            {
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
    SHELL.set(None);
    drop(shell);
    // Closing the player: playback pauses and the state is saved.
    drop(control);
    result
}
