//! The whole player, run as it runs for a listener but for its window: the
//! engine, Playback Core, the Library, the Plugin Host and the Visualization
//! Host, on a device that keeps what it takes.

#![allow(dead_code, reason = "each test file uses its own part of the rig")]

pub mod flac;

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use softaux_library::TrackRef;
use softaux_library::reading::Priority;
use softaux_library::service::LibraryEvent;
use softaux_platform::audio_device::Recording;
use softaux_playback_core::core::{Command, Place, PluginCommand, Target};
use softaux_playback_core::state::{
    Change, Notice, ParamValue, PlayState, SlotId, SlotStatus, State,
};
use softaux_player::plugins::PluginPaths;
use softaux_player::startup::{self, Discovery, Options, Started};
use softaux_plugin_host::package::PACKAGE_EXTENSION;
use softaux_test_fixtures::Fixture;
use softaux_test_fixtures::model::{gain, sxpcm};
use softaux_visualization_host::gpu::{virtual_features, virtual_limits};
use softaux_visualization_host::host;
use softaux_visualization_host::target::SurfaceSize;
use tempfile::TempDir;

pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;

/// The samples of a file of the queue: a signal that is different in every
/// file, is never silent, and does not come round again within a file.
pub fn signal(file: u64, frames: u64) -> Vec<i32> {
    (0..frames)
        .flat_map(|frame| {
            let value = ((frame * 7919 + file * 1543) % 20_011) as i32 - 10_005;
            let value = if value == 0 { 1 } else { value };
            [value, -value]
        })
        .collect()
}

/// A signal no stretch of which comes again anywhere in it, and that is
/// never silent: for finding where in a file what was heard is from.
pub fn unrepeating(frames: u64) -> Vec<i32> {
    (0..frames)
        .flat_map(|frame| {
            let mixed = frame.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 48;
            let value = (mixed as i32 % 20_000) - 10_000;
            let value = if value == 0 { 1 } else { value };
            [value, -value]
        })
        .collect()
}

pub fn as_f32(samples: &[i32]) -> Vec<f32> {
    samples
        .iter()
        .map(|sample| sxpcm::sample_to_f32(*sample, 16))
        .collect()
}

/// Interleaved audio without the silence before and after it.
pub fn trimmed(samples: &[f32]) -> &[f32] {
    let Some(first) = samples.iter().position(|sample| *sample != 0.0) else {
        return &[];
    };
    let last = samples
        .iter()
        .rposition(|sample| *sample != 0.0)
        .unwrap_or(first);
    // Whole frames.
    let first = first - first % CHANNELS;
    let end = (last / CHANNELS + 1) * CHANNELS;
    &samples[first..end]
}

/// What the gain fixture makes of interleaved audio at a constant gain,
/// with what it still puts out after the audio has ended.
pub fn through_gain(interleaved: &[f32], gain: f32) -> Vec<f32> {
    let frames = interleaved.len() / CHANNELS + gain::LATENCY_FRAMES + gain::TAIL_FRAMES;
    let mut planar = vec![0.0; frames * CHANNELS];
    for (index, sample) in interleaved.iter().enumerate() {
        planar[(index % CHANNELS) * frames + index / CHANNELS] = *sample;
    }
    let output = gain::reference(&planar, CHANNELS, gain);
    let mut interleaved = vec![0.0; output.len()];
    for (index, sample) in interleaved.iter_mut().enumerate() {
        *sample = output[(index % CHANNELS) * frames + index / CHANNELS];
    }
    interleaved
}

/// Audio delayed by a number of frames, as a bypassed plugin with that
/// latency delays it.
pub fn delayed(interleaved: &[f32], frames: usize) -> Vec<f32> {
    let mut output = vec![0.0; frames * CHANNELS];
    output.extend_from_slice(interleaved);
    output
}

/// Where two streams of audio first differ, or `None` when they are the same.
pub fn first_difference(actual: &[f32], expected: &[f32]) -> Option<String> {
    let differs = actual
        .iter()
        .zip(expected)
        .position(|(actual, expected)| actual != expected);
    match differs {
        Some(index) => Some(format!(
            "frame {} of {}: {} where {} was expected",
            index / CHANNELS,
            expected.len() / CHANNELS,
            actual[index],
            expected[index]
        )),
        None if actual.len() != expected.len() => Some(format!(
            "{} frames where {} were expected, the same as far as the shorter goes",
            actual.len() / CHANNELS,
            expected.len() / CHANNELS
        )),
        None => None,
    }
}

/// The player, running.
pub struct Player {
    pub started: Started,
    pub changes: Receiver<Change>,
    pub state: State,
    pub notices: Vec<Notice>,
    pub recording: Recording,
    /// Frames the visualizer has drawn and handed over.
    pub frames_drawn: u64,
    /// Tracks whose tags the Library has read.
    pub tags_read: u64,
    /// What the Library has answered about tags and pictures, when the
    /// player was started to keep it.
    pub library_answers: Vec<LibraryEvent>,
    keeps_library_answers: bool,
    /// The visualizer draws on the processor, with no GPU: as on the
    /// machines the tests are run on for every change.
    pub software_gpu: bool,
    /// The sizes the visualization area is given in turn.
    pub resizes: u32,
    resized: Instant,
    tickets: u64,
    pub directory: TempDir,
    /// One player runs at a time: the runs measure what a machine with
    /// time to spare does.
    _alone: MutexGuard<'static, ()>,
}

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

impl Player {
    /// Starts the player with these plugins installed, a GPU device for the
    /// visualization, and nothing saved.
    pub fn start(plugins: &[Fixture]) -> Self {
        Self::start_on(plugins, true)
    }

    /// As [`Player::start`]. Without `recorded` the device keeps nothing of
    /// what it takes, which is what a run of hours needs.
    pub fn start_on(plugins: &[Fixture], recorded: bool) -> Self {
        Self::start_with(plugins, None, recorded)
    }

    /// Starts the player with the plugin packages in `bundled` as the ones
    /// it came with, and none installed by the listener. What the Library
    /// answers is kept.
    pub fn start_with_bundled(bundled: &Path) -> Self {
        let mut player = Self::start_with(&[], Some(bundled), true);
        player.keeps_library_answers = true;
        player
    }

    fn start_with(plugins: &[Fixture], bundled: Option<&Path>, recorded: bool) -> Self {
        let bundled_packages = bundled.map_or(0, |directory| {
            std::fs::read_dir(directory)
                .expect("the directory of bundled plugins is there")
                .filter(|entry| {
                    entry.as_ref().is_ok_and(|entry| {
                        entry.path().extension().and_then(|end| end.to_str())
                            == Some(PACKAGE_EXTENSION)
                    })
                })
                .count()
        });
        let alone = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let directory = TempDir::new().unwrap();
        let at = |name: &str| directory.path().join(name);
        std::fs::create_dir(at("plugins")).unwrap();
        for plugin in plugins {
            std::fs::write(
                at("plugins").join(format!("{}.{PACKAGE_EXTENSION}", plugin.id())),
                plugin.package(),
            )
            .unwrap();
        }
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .expect("a GPU, or a software one, is there to test with");
        let software_gpu = adapter.get_info().device_type == wgpu::DeviceType::Cpu;
        let gpu = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: virtual_features(),
            required_limits: virtual_limits(),
            ..Default::default()
        }))
        .unwrap();
        let recording = Recording::default();
        let started = startup::start(
            Options {
                plugins: PluginPaths {
                    bundled: bundled.map(Path::to_owned),
                    installed: at("plugins"),
                    cache: at("cache"),
                },
                config: at("config"),
                playlists: at("playlists"),
                library: at("library.db"),
                no_sound: true,
                recording: recorded.then(|| recording.clone()),
                desktop: false,
                instance: None,
                files: Vec::new(),
            },
            Discovery::First,
            false,
            Some(gpu),
            false,
        )
        .unwrap();
        let changes = started.control.subscribe();
        let mut player = Self {
            started,
            changes,
            state: State::default(),
            notices: Vec::new(),
            recording,
            frames_drawn: 0,
            tags_read: 0,
            library_answers: Vec::new(),
            keeps_library_answers: false,
            software_gpu,
            resizes: 0,
            resized: Instant::now(),
            tickets: 0,
            directory,
            _alone: alone,
        };
        player.wait("the plugins to be known", |state| {
            state.plugins.installed.len() == plugins.len() + bundled_packages
        });
        player
    }

    pub fn command(&self, command: Command) {
        self.started.control.command(command);
    }

    pub fn plugin(&self, command: PluginCommand) {
        self.command(Command::Plugin(command));
    }

    /// Takes in what Playback Core has published, and does the window's
    /// part for the visualization: frames are taken and their textures
    /// handed back.
    pub fn pump(&mut self) {
        for change in self.changes.try_iter() {
            if let Change::Notice(notice) = &change {
                self.notices.push(notice.clone());
            }
            self.state.apply(&change);
        }
        if let Some(visualization) = &self.started.visualization {
            for frame in visualization.frames.try_iter() {
                self.frames_drawn += 1;
                let _ = visualization.returns.send(frame.texture);
            }
        }
        for event in self.started.library_events.try_iter() {
            if matches!(event, LibraryEvent::Metadata { result: Ok(_), .. }) {
                self.tags_read += 1;
            }
            if self.keeps_library_answers
                && matches!(
                    event,
                    LibraryEvent::Metadata { .. } | LibraryEvent::CoverArt { .. }
                )
            {
                self.library_answers.push(event);
            }
        }
    }

    /// Waits until the state is as `reached` says.
    pub fn wait(&mut self, what: &str, reached: impl Fn(&State) -> bool) {
        let started = Instant::now();
        loop {
            self.pump();
            if reached(&self.state) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "waited a minute for {what}; the chain is {:?}, the transport {:?}, notices {:?}",
                self.state.chain,
                self.state.transport,
                self.notices
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Lets time pass, with the window's part done meanwhile.
    pub fn run_for(&mut self, time: Duration) {
        let until = Instant::now() + time;
        while Instant::now() < until {
            self.pump();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Writes a file of the queue and returns its path and samples.
    pub fn file(&self, number: u64, frames: u64) -> (PathBuf, Vec<i32>) {
        let samples = signal(number, frames);
        let path = self
            .directory
            .path()
            .join(format!("track-{number:02}.sxpcm"));
        write_pcm(&path, frames, &samples, Vec::new());
        (path, samples)
    }

    /// Adds an effect to the end of the chain and waits until it is in
    /// use. Returns its slot.
    pub fn add_effect(&mut self, plugin: Fixture, params: &[(&str, ParamValue)]) -> SlotId {
        self.add_effect_of(plugin.id(), params)
    }

    /// Adds the effect plugin of this id to the end of the chain, as
    /// [`Player::add_effect`] does a fixture.
    pub fn add_effect_of(&mut self, plugin: &str, params: &[(&str, ParamValue)]) -> SlotId {
        let before = self.state.chain.len();
        self.plugin(PluginCommand::AddSlot {
            plugin: plugin.to_owned(),
            at: None,
        });
        self.wait("the effect to be in the chain", |state| {
            state.chain.len() > before
        });
        let slot = self.state.chain[before].id;
        for (param, value) in params {
            self.plugin(PluginCommand::SetParam {
                target: Target::Slot(slot),
                param: (*param).to_owned(),
                value: *value,
            });
        }
        self.wait("the effect to be active", |state| {
            state
                .chain
                .iter()
                .any(|entry| entry.id == slot && entry.status == SlotStatus::Active)
        });
        slot
    }

    /// Has the fixture visualizer draw in an area of the window.
    pub fn show_visualizer(&mut self) {
        self.show_visualizer_of(Fixture::Visualizer.id());
    }

    /// Has the visualizer plugin of this id draw in an area of the window.
    pub fn show_visualizer_of(&mut self, plugin: &str) {
        self.plugin(PluginCommand::SelectVisualizer(Some(plugin.to_owned())));
        self.plugin(PluginCommand::ShowVisualizer(true));
        self.resize();
        if let Some(visualization) = &self.started.visualization {
            visualization.host.send(host::Command::Visible(true));
        }
    }

    /// Waits until the selected visualizer has handed over a frame, so the
    /// next run starts with it active rather than still loading.
    pub fn wait_for_visualizer(&mut self) {
        let drawn = self.frames_drawn;
        let started = Instant::now();
        loop {
            self.pump();
            assert!(
                self.started
                    .visualization
                    .as_ref()
                    .is_some_and(|visualization| visualization.host.is_running()),
                "the visualization host is not running; notices {:?}",
                self.notices
            );
            assert!(
                !self
                    .notices
                    .iter()
                    .any(|notice| matches!(notice, Notice::VisualizerStopped { .. })),
                "the visualizer stopped before the run; notices {:?}",
                self.notices
            );
            if self.frames_drawn > drawn {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "waited a minute for the visualizer to draw; host running: {}, notices {:?}",
                self.started
                    .visualization
                    .as_ref()
                    .is_some_and(|visualization| visualization.host.is_running()),
                self.notices
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Gives the visualization area another size, as a resized window does.
    pub fn resize(&mut self) {
        self.resizes += 1;
        self.resized = Instant::now();
        if let Some(visualization) = &self.started.visualization {
            visualization
                .host
                .send(host::Command::Surface(Some(SurfaceSize {
                    width: 320 + 16 * (self.resizes % 7),
                    height: 200 + 12 * (self.resizes % 5),
                    scale: 1.0,
                })));
        }
    }

    /// Writes a folder of small files with tags, and has the Library walk
    /// it and read the tags of every file in it. The window's part is done
    /// between files, so frames and resizes continue during the scan.
    pub fn scan_a_folder(&mut self, files: u64) {
        let folder = self.directory.path().join("library");
        std::fs::create_dir_all(&folder).unwrap();
        for number in 0..files {
            let path = folder.join(format!("{number:04}.sxpcm"));
            write_pcm(
                &path,
                480,
                &signal(number, 480),
                vec![("title".into(), format!("Track {number}"))],
            );
            self.tickets += 1;
            self.started.library.request_metadata(
                self.tickets,
                TrackRef::file(&path),
                Priority::Background,
            );
            self.pump();
            if self.resized.elapsed() >= Duration::from_millis(200) {
                self.resize();
            }
        }
        self.tickets += 1;
        self.started.library.expand(self.tickets, vec![folder]);
    }

    /// Has the Library walk the folder of [`Player::scan_a_folder`] again
    /// and asked for the tags of its files again, as they are: what looking
    /// at a folder a second time does.
    pub fn look_at_the_folder_again(&mut self, files: u64) {
        let folder = self.directory.path().join("library");
        for number in 0..files {
            self.tickets += 1;
            self.started.library.request_metadata(
                self.tickets,
                TrackRef::file(folder.join(format!("{number:04}.sxpcm"))),
                Priority::Background,
            );
        }
        self.tickets += 1;
        self.started.library.expand(self.tickets, vec![folder]);
    }

    /// Plays these files as the queue, from the first.
    pub fn play(&mut self, files: Vec<PathBuf>) {
        self.command(Command::Add {
            sources: files,
            place: Place::End,
            play: true,
        });
        self.wait("playback to start", |state| {
            state.transport.state == PlayState::Playing
        });
    }

    /// Waits for the queue to have been played to its end, resizing the
    /// visualization area five times a second meanwhile, and then for the
    /// device to have taken what was still on its way.
    pub fn play_to_the_end(&mut self) {
        let started = Instant::now();
        loop {
            self.pump();
            if self.state.transport.state == PlayState::Stopped {
                break;
            }
            if self.resized.elapsed() >= Duration::from_millis(200) {
                self.resize();
            }
            assert!(
                started.elapsed() < Duration::from_secs(180),
                "the queue did not come to its end; the transport is {:?}",
                self.state.transport
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        self.run_for(Duration::from_millis(700));
    }

    /// Sets a parameter of a decoder plugin. It holds from the next file
    /// that is opened.
    pub fn set_decoder_param(&self, decoder: Fixture, param: &str, value: ParamValue) {
        self.plugin(PluginCommand::SetParam {
            target: Target::Decoder(decoder.id().to_owned()),
            param: param.to_owned(),
            value,
        });
    }

    /// What the device has taken, without the silence around it.
    pub fn heard(&self) -> Vec<f32> {
        trimmed(&self.recording.from(0)).to_vec()
    }
}

pub fn write_pcm(path: &Path, frames: u64, samples: &[i32], tags: Vec<(String, String)>) {
    let header = sxpcm::Header {
        sample_rate: RATE,
        channels: CHANNELS as u16,
        bits_per_sample: 16,
        frames,
        tags,
        picture: None,
    };
    std::fs::write(path, sxpcm::write_file(&header, samples)).unwrap();
}
