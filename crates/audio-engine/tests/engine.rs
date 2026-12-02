//! The engine from the outside: files in, audio at the device and events out.
//!
//! The device here is a fake whose callback the test calls itself, so the
//! test decides when the "device" takes audio and sees exactly what it got.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use softaux_audio_engine::attribution::UnderrunCause;
use softaux_audio_engine::chain::{ChainUpdate, PreparedSlot, Retired, UpdateEntry};
use softaux_audio_engine::decode::{PipelineFormat, TrackFailure, TrackRequest};
use softaux_audio_engine::engine::{Engine, EngineConfig, EngineEvent};
use softaux_audio_engine::output::{DEFAULT_BUFFER, RAMP};
use softaux_audio_engine::stretch::StretcherSource;
use softaux_platform::audio_device::{
    AudioHost, CallbackTiming, DeviceChoice, DeviceError, DeviceInfo, MakeCallback, OutputBuffer,
    OutputFormat, OutputStream, SampleFormat, StreamCallbacks, StreamProblem,
};
use softaux_plugin_host::catalog::{Origin, load_package};
use softaux_plugin_host::decoder::ParamValue;
use softaux_plugin_host::decoders::{CompiledDecoder, Decoders};
use softaux_plugin_host::dsp::{DspInstance, DspTimeLimits, StreamConfig};
use softaux_plugin_host::engine as wasm_engine;
use softaux_plugin_host::host_state::Assets;
use softaux_plugin_host::manifest::PluginKind;
use softaux_plugin_host::package::{PACKAGE_EXTENSION, PackageLimits};
use softaux_plugin_host::sandbox::{InstanceConfig, PluginRuntime};
use softaux_plugin_host::stretcher::StretcherTimeLimits;
use softaux_test_fixtures::Fixture;
use softaux_test_fixtures::model::{
    faulty_decoder, faulty_stretcher, gain, rate, stretcher, sxpcm, sxtone,
};
use tempfile::TempDir;
use wasmtime::component::Component;

const RATE: u32 = 48_000;
const WAIT: Duration = Duration::from_secs(30);
/// Frames the fake device takes per callback.
const DEVICE_BLOCK: usize = 512;
/// Frames in one fade at the test rate.
const RAMP_FRAMES: usize = (RATE as usize * RAMP.as_millis() as usize) / 1000;

type SharedCallbacks = Rc<RefCell<Option<StreamCallbacks>>>;

const DEVICE_FORMAT: OutputFormat = OutputFormat {
    sample_rate: RATE,
    channels: 2,
    sample_format: SampleFormat::F32,
};

/// What a test can see of the fake host and do to it.
#[derive(Clone)]
struct HostHandles {
    /// The callbacks of the stream that is open.
    callbacks: SharedCallbacks,
    /// The format the device has the next time it is opened.
    format: Rc<Cell<OutputFormat>>,
    /// Whether opening the device fails, as when there is none.
    unavailable: Rc<Cell<bool>>,
    /// How many times the device has been opened.
    opens: Rc<Cell<u32>>,
    /// How many streams are open.
    streams: Rc<Cell<u32>>,
    /// The device asked for at each open.
    choices: Rc<RefCell<Vec<DeviceChoice>>>,
}

impl HostHandles {
    fn new() -> Self {
        Self {
            callbacks: Rc::new(RefCell::new(None)),
            format: Rc::new(Cell::new(DEVICE_FORMAT)),
            unavailable: Rc::new(Cell::new(false)),
            opens: Rc::new(Cell::new(0)),
            streams: Rc::new(Cell::new(0)),
            choices: Rc::new(RefCell::new(Vec::new())),
        }
    }
}

/// A host whose one device does nothing by itself: the test calls the
/// stream's callbacks.
struct FakeHost {
    handles: HostHandles,
}

struct FakeStream {
    format: OutputFormat,
    handles: HostHandles,
}

impl Drop for FakeStream {
    fn drop(&mut self) {
        // A stream that is closed lets go of its callbacks.
        self.handles.callbacks.borrow_mut().take();
        self.handles.streams.set(self.handles.streams.get() - 1);
    }
}

impl OutputStream for FakeStream {
    fn format(&self) -> OutputFormat {
        self.format
    }
}

impl AudioHost for FakeHost {
    fn backend(&self) -> String {
        "fake".into()
    }

    fn output_devices(&self) -> Result<Vec<DeviceInfo>, DeviceError> {
        Ok(Vec::new())
    }

    fn open_output(
        &self,
        choice: &DeviceChoice,
        make_callback: MakeCallback,
    ) -> Result<Box<dyn OutputStream>, DeviceError> {
        if self.handles.unavailable.get() {
            return Err(DeviceError::NoDevice);
        }
        self.handles.opens.set(self.handles.opens.get() + 1);
        self.handles.choices.borrow_mut().push(choice.clone());
        let format = self.handles.format.get();
        *self.handles.callbacks.borrow_mut() = Some(make_callback(format));
        self.handles.streams.set(self.handles.streams.get() + 1);
        Ok(Box::new(FakeStream {
            format,
            handles: self.handles.clone(),
        }))
    }
}

/// An engine over the fixture decoders, with the fake device's callback.
struct Rig {
    engine: Engine,
    host: HostHandles,
    runtime: Arc<PluginRuntime>,
    directory: TempDir,
    next_id: u64,
    /// Everything the engine has reported.
    events: Vec<EngineEvent>,
}

/// The fixture decoders, compiled, and where their packages are.
fn decoders(runtime: &PluginRuntime, directory: &TempDir) -> Decoders {
    let compiled = [
        Fixture::PcmDecoder,
        Fixture::ToneDecoder,
        Fixture::FaultyDecoder,
    ]
    .into_iter()
    .map(|fixture| {
        let package = directory
            .path()
            .join(format!("{}.{PACKAGE_EXTENSION}", fixture.id()));
        std::fs::write(&package, fixture.package()).unwrap();
        let (plugin, component) = load_package(&package, &PackageLimits::default()).unwrap();
        CompiledDecoder {
            plugin,
            origin: Origin::Bundled,
            package,
            component: Component::new(runtime.engine(), component).unwrap(),
        }
    })
    .collect();
    Decoders::new(compiled)
}

fn config(
    host: &HostHandles,
    runtime: &Arc<PluginRuntime>,
    decoders: Decoders,
    faulty_params: Vec<ParamValue>,
    idle_close: Duration,
) -> EngineConfig {
    EngineConfig {
        host: Box::new(FakeHost {
            handles: host.clone(),
        }),
        device: DeviceChoice::Default,
        idle_close,
        runtime: Arc::clone(runtime),
        decoders: Arc::new(RwLock::new(decoders)),
        decoder_params: Arc::new(move |id| {
            if id == Fixture::FaultyDecoder.id() {
                faulty_params.clone()
            } else {
                Vec::new()
            }
        }),
        volume: 1.0,
        rendered_buffer: DEFAULT_BUFFER,
        block_frames: 512,
    }
}

fn rig_with(faulty_params: Vec<ParamValue>, decode_limit: Duration) -> Rig {
    rig_closing_after(faulty_params, decode_limit, Duration::from_secs(60))
}

/// How long after playback stops the device is closed in the tests of that.
const IDLE: Duration = Duration::from_millis(100);

/// An engine that closes its device when nothing has played for [`IDLE`].
fn rig_closing_when_idle() -> Rig {
    rig_closing_after(Vec::new(), Duration::from_secs(30), IDLE)
}

fn rig_closing_after(
    faulty_params: Vec<ParamValue>,
    decode_limit: Duration,
    idle_close: Duration,
) -> Rig {
    let directory = TempDir::new().unwrap();
    let runtime = Arc::new(PluginRuntime::new(wasm_engine::new().unwrap()).unwrap());
    let mut decoders = decoders(&runtime, &directory);
    decoders.times.decode = decode_limit;
    let host = HostHandles::new();
    let engine =
        Engine::start(config(&host, &runtime, decoders, faulty_params, idle_close)).unwrap();
    Rig {
        engine,
        host,
        runtime,
        directory,
        next_id: 1,
        events: Vec::new(),
    }
}

fn rig() -> Rig {
    rig_with(Vec::new(), Duration::from_secs(30))
}

impl Rig {
    fn track(&mut self, name: &str, contents: &[u8]) -> TrackRequest {
        let path: PathBuf = self.directory.path().join(name);
        std::fs::write(&path, contents).unwrap();
        let id = self.next_id;
        self.next_id += 1;
        TrackRequest {
            id,
            path,
            subsong: 0,
            start_frame: 0,
        }
    }

    fn poll(&mut self) {
        let events = self.engine.poll();
        self.events.extend(events);
    }

    /// Lets the device take one block, whatever is buffered, and returns the
    /// frames it played (not the silence around them).
    fn device_takes_a_block(&mut self) -> Vec<f32> {
        let channels = usize::from(self.host.format.get().channels);
        let mut buffer = vec![0.0f32; DEVICE_BLOCK * channels];
        let before = self.engine.frames_played();
        self.host
            .callbacks
            .borrow_mut()
            .as_mut()
            .expect("the device is open")
            .render
            .render(OutputBuffer::F32(&mut buffer), CallbackTiming::now());
        let played = (self.engine.frames_played() - before) as usize;
        buffer.truncate(played * channels);
        self.poll();
        buffer
    }

    /// Has the open stream report that its device has gone or changed, and
    /// lets the engine act on it.
    fn device_changes(&mut self) {
        let problem = StreamProblem::DeviceChanged("the device changed".into());
        (self
            .host
            .callbacks
            .borrow_mut()
            .as_mut()
            .expect("the device is open")
            .problem)(problem);
        self.poll();
    }

    /// Lets time pass with nothing playing until the engine has closed the
    /// device.
    fn idle_until_the_device_is_closed(&mut self) {
        let deadline = Instant::now() + WAIT;
        while self.engine.device_is_open() {
            assert!(Instant::now() < deadline, "the device is still open");
            std::thread::sleep(Duration::from_millis(5));
            self.poll();
        }
    }

    /// Lets twice the idle period pass.
    fn idle_for_twice_the_idle_period(&mut self) {
        let until = Instant::now() + 2 * IDLE;
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
            self.poll();
        }
    }

    fn reopened(&self) -> Vec<&EngineEvent> {
        self.events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    EngineEvent::OutputReopened { .. } | EngineEvent::DeviceUnavailable { .. }
                )
            })
            .collect()
    }

    /// Lets the device take a block once there is a block and a fade's worth
    /// of audio for it, as a device taking audio at its own steady pace finds
    /// there to be. When nothing more arrives for a while, it takes what
    /// there is.
    fn device_takes_audio(&mut self) -> Vec<f32> {
        let enough = (DEVICE_BLOCK + 2 * RAMP_FRAMES) as u64;
        let mut last_buffered = self.engine.buffered_frames();
        let mut unchanged_since = Instant::now();
        loop {
            let buffered = self.engine.buffered_frames();
            if buffered != last_buffered {
                last_buffered = buffered;
                unchanged_since = Instant::now();
            }
            if buffered >= enough || unchanged_since.elapsed() > Duration::from_millis(150) {
                return self.device_takes_a_block();
            }
            self.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Lets the device take audio until `done` holds, and returns what it
    /// played.
    fn play_until(&mut self, done: impl Fn(&Rig) -> bool) -> Vec<f32> {
        let mut played = Vec::new();
        let deadline = Instant::now() + WAIT;
        while !done(self) {
            assert!(
                Instant::now() < deadline,
                "still waiting; events so far: {:?}",
                self.events
            );
            played.extend(self.device_takes_audio());
        }
        played
    }

    fn play_to_the_end(&mut self) -> Vec<f32> {
        self.play_until(|rig| rig.events.contains(&EngineEvent::EndOfAudio))
    }

    fn play_frames(&mut self, frames: u64) -> Vec<f32> {
        let target = self.engine.frames_played() + frames;
        self.play_until(|rig| rig.engine.frames_played() >= target)
    }

    /// The events about what the listener hears, in order.
    fn heard(&self) -> Vec<EngineEvent> {
        self.events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    EngineEvent::TrackStarted { .. }
                        | EngineEvent::TrackBoundary { .. }
                        | EngineEvent::EndOfAudio
                )
            })
            .cloned()
            .collect()
    }

    /// Has the engine use the stretcher fixture, holding back `hold` frames.
    fn use_the_stretcher(&mut self, hold: i32) {
        self.engine.set_stretcher(Some(StretcherSource {
            plugin: Fixture::Stretcher.id().to_owned(),
            component: Component::new(self.runtime.engine(), Fixture::Stretcher.component())
                .unwrap(),
            config: Box::new(|| InstanceConfig {
                kind: PluginKind::Stretcher,
                plugin: Some(Fixture::Stretcher.id().to_owned()),
                memory_ceiling: 64 * 1024 * 1024,
                assets: Assets::none(),
            }),
            params: vec![ParamValue::Integer(hold)],
            times: StretcherTimeLimits::default(),
        }));
    }

    /// Has the engine use the faulty stretcher fixture, which does what
    /// `mode` says once it has taken `good_frames` frames of input.
    fn use_the_faulty_stretcher(
        &mut self,
        mode: faulty_stretcher::Mode,
        work: i32,
        good_frames: i32,
    ) {
        self.engine.set_stretcher(Some(StretcherSource {
            plugin: Fixture::FaultyStretcher.id().to_owned(),
            component: Component::new(self.runtime.engine(), Fixture::FaultyStretcher.component())
                .unwrap(),
            config: Box::new(|| InstanceConfig {
                kind: PluginKind::Stretcher,
                plugin: Some(Fixture::FaultyStretcher.id().to_owned()),
                memory_ceiling: 64 * 1024 * 1024,
                assets: Assets::none(),
            }),
            params: vec![
                ParamValue::Choice(mode.choice()),
                ParamValue::Integer(work),
                ParamValue::Integer(good_frames),
            ],
            times: StretcherTimeLimits {
                process: Duration::from_secs(120),
                ..StretcherTimeLimits::default()
            },
        }));
    }

    /// The failures of the stretcher the engine has reported.
    fn stretcher_failures(&self) -> Vec<&EngineEvent> {
        self.events
            .iter()
            .filter(|event| matches!(event, EngineEvent::StretcherFailed { .. }))
            .collect()
    }

    fn gain_slot(&self, id: u64, gain: f32) -> Box<PreparedSlot> {
        self.slot(Fixture::Gain, id, gain)
    }

    /// A slot of the rate fixture, which plays audio at `tempo`.
    fn rate_slot(&self, id: u64, tempo: f32) -> Box<PreparedSlot> {
        self.slot(Fixture::Rate, id, tempo)
    }

    /// Makes the chain one slot of the rate fixture at `tempo`.
    fn play_at(&mut self, tempo: f32) {
        let slot = self.rate_slot(1, tempo);
        let update = Box::new(ChainUpdate {
            entries: vec![UpdateEntry {
                id: 1,
                bypassed: false,
                slot: Some(slot),
            }],
        });
        assert!(self.engine.set_chain(update).is_ok());
    }

    /// A slot of a fixture whose one parameter is a number.
    fn slot(&self, fixture: Fixture, id: u64, value: f32) -> Box<PreparedSlot> {
        let component = Component::new(self.runtime.engine(), fixture.component()).unwrap();
        let instance = DspInstance::prepare(
            &self.runtime,
            &component,
            InstanceConfig {
                kind: PluginKind::Dsp,
                plugin: None,
                memory_ceiling: 64 * 1024 * 1024,
                assets: Assets::none(),
            },
            StreamConfig {
                sample_rate: RATE,
                channels: 2,
                max_block_frames: 512,
                max_output_frames: 512,
            },
            &[ParamValue::Number(value)],
            DspTimeLimits::default(),
        )
        .unwrap();
        Box::new(PreparedSlot::new(id, instance, 2, 512))
    }
}

fn pcm(sample_rate: u32, samples: &[i32]) -> Vec<u8> {
    let header = sxpcm::Header {
        sample_rate,
        channels: 2,
        bits_per_sample: 16,
        frames: (samples.len() / 2) as u64,
        tags: Vec::new(),
        picture: None,
    };
    sxpcm::write_file(&header, samples)
}

/// Stereo samples, frame by frame: the left channel is the frame number, so
/// that a position in the file can be read off the audio.
fn counting(frames: usize) -> Vec<i32> {
    (0..frames as i32)
        .flat_map(|frame| [frame % 30_000, -(frame % 30_000)])
        .collect()
}

fn as_f32(samples: &[i32]) -> Vec<f32> {
    samples
        .iter()
        .map(|sample| sxpcm::sample_to_f32(*sample, 16))
        .collect()
}

/// What the stretcher fixture makes of `samples`, stereo with the channels of
/// each frame next to each other, at `tempo`.
fn stretched(samples: &[f32], tempo: f64) -> Vec<f32> {
    let planar: Vec<f32> = (0..2)
        .flat_map(|channel| samples.iter().skip(channel).step_by(2).copied())
        .collect();
    let made = stretcher::Stretcher::new(2).process(&planar, tempo).samples;
    let count = made.len() / 2;
    (0..count)
        .flat_map(|frame| [made[frame], made[count + frame]])
        .collect()
}

/// Where two streams of audio first differ, or `None` when they are the same.
fn first_difference(actual: &[f32], expected: &[f32]) -> Option<String> {
    if actual.len() != expected.len() {
        return Some(format!(
            "{} samples, expected {}",
            actual.len(),
            expected.len()
        ));
    }
    actual
        .iter()
        .zip(expected)
        .position(|(actual, expected)| actual != expected)
        .map(|index| format!("sample {index}: {} and {}", actual[index], expected[index]))
}

// nornheim: SOFT-13/AC16
#[test]
fn file_in_the_device_format_reaches_the_device_bit_for_bit() {
    let mut rig = rig();
    let samples = counting(20_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));

    rig.engine.play(track);
    let played = rig.play_to_the_end();

    assert_eq!(first_difference(&played, &as_f32(&samples)), None);
}

// nornheim: SOFT-16/AC13
#[test]
fn one_track_is_reported_as_started_and_then_as_the_end_of_audio() {
    let mut rig = rig();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(20_000)));

    rig.engine.play(track);
    rig.play_to_the_end();

    assert_eq!(
        rig.heard(),
        [
            EngineEvent::TrackStarted {
                track: 1,
                position: 0
            },
            EngineEvent::EndOfAudio,
        ]
    );
}

// nornheim: SOFT-16/AC7
#[test]
fn next_track_reaches_the_device_directly_after_the_last_frame_of_the_current_one() {
    let mut rig = rig();
    let (first, second) = (counting(15_000), counting(9_000));
    let first_track = rig.track("a.sxpcm", &pcm(RATE, &first));
    let second_track = rig.track("b.sxpcm", &pcm(RATE, &second));

    rig.engine.play(first_track);
    rig.engine.set_next(Some(second_track));
    let played = rig.play_to_the_end();

    let expected = [as_f32(&first), as_f32(&second)].concat();
    assert_eq!(first_difference(&played, &expected), None);
}

// nornheim: SOFT-16/AC13
#[test]
fn track_set_to_follow_itself_is_reported_as_a_boundary_from_it_to_itself() {
    let mut rig = rig();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(15_000)));

    rig.engine.play(track.clone());
    rig.engine.set_next(Some(track));
    rig.play_to_the_end();

    assert_eq!(
        rig.heard(),
        [
            EngineEvent::TrackStarted {
                track: 1,
                position: 0
            },
            EngineEvent::TrackBoundary { from: 1, to: 1 },
            EngineEvent::EndOfAudio,
        ]
    );
}

// nornheim: SOFT-16/AC13
#[test]
fn gapless_transition_is_reported_as_a_boundary_between_the_two_tracks() {
    let mut rig = rig();
    let first_track = rig.track("a.sxpcm", &pcm(RATE, &counting(15_000)));
    let second_track = rig.track("b.sxpcm", &pcm(RATE, &counting(9_000)));

    rig.engine.play(first_track);
    rig.engine.set_next(Some(second_track));
    rig.play_to_the_end();

    assert_eq!(
        rig.heard(),
        [
            EngineEvent::TrackStarted {
                track: 1,
                position: 0
            },
            EngineEvent::TrackBoundary { from: 1, to: 2 },
            EngineEvent::EndOfAudio,
        ]
    );
}

// nornheim: SOFT-16/AC7
#[test]
fn tone_split_across_two_files_of_different_rates_continues_smoothly_across_the_join() {
    let mut rig = rig();
    // A 440 Hz tone: the first half second at 44.1 kHz, the rest at 48 kHz,
    // continuing at the phase the first file ends with.
    let sine = |rate: u32, from_seconds: f64, frames: usize| -> Vec<i32> {
        (0..frames)
            .flat_map(|frame| {
                let time = from_seconds + frame as f64 / f64::from(rate);
                let sample =
                    ((time * 440.0 * std::f64::consts::TAU).sin() * 20_000.0).round() as i32;
                [sample, sample]
            })
            .collect()
    };
    let first_track = rig.track("a.sxpcm", &pcm(44_100, &sine(44_100, 0.0, 22_050)));
    let second_track = rig.track("b.sxpcm", &pcm(RATE, &sine(RATE, 0.5, 24_000)));

    rig.engine.play(first_track);
    rig.engine.set_next(Some(second_track));
    let played = rig.play_to_the_end();

    // The first file is 24 000 frames at the device rate, so the join is at
    // frame 24 000. A 440 Hz tone at this level moves by at most 0.036 per
    // frame; a gap or a repeated frame at the join would show as a larger step.
    let left: Vec<f32> = played.iter().step_by(2).copied().collect();
    let largest_step = left[23_900..24_100]
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0f32, f32::max);
    assert!(
        largest_step < 0.04,
        "the largest step near the join was {largest_step}"
    );
}

// nornheim: SOFT-16/AC8
#[test]
fn next_track_replaced_before_the_boundary_is_the_one_that_follows() {
    let mut rig = rig();
    let first = counting(60_000);
    let replacement = counting(5_000);
    let first_track = rig.track("a.sxpcm", &pcm(RATE, &first));
    let unwanted = rig.track("b.sxpcm", &pcm(RATE, &vec![1000; 10_000]));
    let wanted = rig.track("c.sxpcm", &pcm(RATE, &replacement));

    rig.engine.play(first_track);
    rig.engine.set_next(Some(unwanted));
    rig.play_frames(2_000);
    rig.engine.set_next(Some(wanted));
    rig.play_to_the_end();

    assert_eq!(
        rig.heard(),
        [
            EngineEvent::TrackStarted {
                track: 1,
                position: 0
            },
            EngineEvent::TrackBoundary { from: 1, to: 3 },
            EngineEvent::EndOfAudio,
        ]
    );
}

// nornheim: SOFT-16/AC12
#[test]
fn position_is_the_number_of_frames_of_the_track_the_device_has_taken() {
    let mut rig = rig();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);

    rig.play_frames(5_000);

    assert_eq!(rig.engine.position(), Some((1, rig.engine.frames_played())));
}

// nornheim: SOFT-16/AC12
#[test]
fn position_lags_the_frames_taken_by_the_latency_of_the_chain() {
    let mut rig = rig();
    let slot = rig.gain_slot(1, 1.0);
    let update = Box::new(ChainUpdate {
        entries: vec![UpdateEntry {
            id: 1,
            bypassed: false,
            slot: Some(slot),
        }],
    });
    assert!(rig.engine.set_chain(update).is_ok());
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);

    rig.play_frames(5_000);

    assert_eq!(
        rig.engine.position(),
        Some((1, rig.engine.frames_played() - gain::LATENCY_FRAMES as u64))
    );
}

// nornheim: SOFT-16/AC9
#[test]
fn paused_device_takes_nothing_beyond_its_fade() {
    let mut rig = rig();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);
    rig.play_frames(5_000);
    rig.engine.pause();
    rig.device_takes_a_block();
    let after_fade = rig.engine.frames_played();

    for _ in 0..20 {
        rig.device_takes_a_block();
    }

    assert_eq!(rig.engine.frames_played(), after_fade);
}

// nornheim: SOFT-16/AC9
#[test]
fn audio_after_resuming_is_what_followed_the_pause_point() {
    let mut rig = rig();
    let samples = counting(40_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));
    rig.engine.play(track);
    rig.play_frames(5_000);
    rig.engine.pause();
    rig.device_takes_a_block();
    let resumed_at = rig.engine.frames_played() as usize;
    rig.engine.resume();

    let rest = rig.play_to_the_end();

    // Past the fade-in, the rest of the file, with nothing lost or repeated.
    let expected = as_f32(&samples[resumed_at * 2..]);
    assert_eq!(
        first_difference(&rest[RAMP_FRAMES * 2..], &expected[RAMP_FRAMES * 2..]),
        None
    );
}

// nornheim: SOFT-16/AC10
#[test]
fn audio_after_a_seek_is_the_file_from_the_position_sought() {
    let mut rig = rig();
    let samples = counting(60_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));
    rig.engine.play(track);
    rig.play_frames(5_000);

    rig.engine.seek(40_000);
    rig.play_until(|rig| rig.heard().len() == 2);
    let heard_before_the_rest = rig.engine.position().unwrap().1 as usize;
    let rest = rig.play_to_the_end();

    // What follows, to the end, is the file from where the position stood.
    // The first frames are still inside the fade-in and are left out.
    let expected = as_f32(&samples[heard_before_the_rest * 2..]);
    assert_eq!(
        first_difference(&rest[RAMP_FRAMES * 2..], &expected[RAMP_FRAMES * 2..]),
        None
    );
}

// nornheim: SOFT-16
#[test]
fn seek_is_reported_as_the_track_starting_at_the_position_sought() {
    let mut rig = rig();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);
    rig.play_frames(5_000);

    rig.engine.seek(40_000);
    rig.play_until(|rig| rig.heard().len() == 2);

    assert_eq!(
        rig.heard()[1],
        EngineEvent::TrackStarted {
            track: 1,
            position: 40_000
        }
    );
}

// nornheim: SOFT-16/AC10
#[test]
fn first_audio_after_a_seek_is_faded_in_from_the_position_sought() {
    let mut rig = rig();
    let samples = counting(60_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));
    rig.engine.play(track);
    rig.play_frames(5_000);
    rig.engine.seek(40_000);
    rig.play_until(|rig| rig.engine.buffered_frames() == 0 || rig.heard().len() == 2);

    let after =
        rig.play_until(|rig| rig.heard().len() == 2 && rig.engine.position().unwrap().1 > 41_000);

    // The audio heard since the seek ends where the position now stands, and
    // by then the fade-in is long over.
    let position = rig.engine.position().unwrap().1 as usize;
    let tail = &after[after.len() - 400..];
    assert_eq!(
        first_difference(tail, &as_f32(&samples[(position - 200) * 2..position * 2])),
        None
    );
}

// nornheim: SOFT-16/AC11
#[test]
fn sound_resumes_within_a_quarter_of_a_second_of_a_seek() {
    let mut rig = rig();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(200_000)));
    rig.engine.play(track);
    rig.play_frames(5_000);

    let sought = Instant::now();
    rig.engine.seek(150_000);
    rig.play_until(|rig| rig.heard().len() == 2);
    let elapsed = sought.elapsed();

    // The two buffers hold more than two seconds of audio between them. The
    // listener does not wait for them to refill.
    assert!(elapsed < Duration::from_millis(250), "it took {elapsed:?}");
}

// nornheim: SOFT-16/AC12
#[test]
fn position_after_a_seek_counts_on_from_the_position_sought() {
    let mut rig = rig();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(200_000)));
    rig.engine.play(track);
    rig.play_frames(5_000);
    rig.engine.seek(100_000);
    rig.play_until(|rig| rig.heard().len() == 2);
    let played_at_start = rig.engine.frames_played();
    let position_at_start = rig.engine.position().unwrap().1;

    rig.play_frames(3_000);

    assert_eq!(
        rig.engine.position().unwrap().1 - position_at_start,
        rig.engine.frames_played() - played_at_start
    );
}

// nornheim: SOFT-16
#[test]
fn track_set_as_next_before_a_seek_still_follows_after_it() {
    let mut rig = rig();
    let first_track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    let second_track = rig.track("b.sxpcm", &pcm(RATE, &counting(4_000)));
    rig.engine.play(first_track);
    rig.engine.set_next(Some(second_track));
    rig.play_frames(5_000);

    rig.engine.seek(50_000);
    rig.play_to_the_end();

    assert_eq!(
        rig.heard()[1..],
        [
            EngineEvent::TrackStarted {
                track: 1,
                position: 50_000
            },
            EngineEvent::TrackBoundary { from: 1, to: 2 },
            EngineEvent::EndOfAudio,
        ]
    );
}

// nornheim: SOFT-16
#[test]
fn playing_another_track_replaces_the_one_being_heard() {
    let mut rig = rig();
    let first_track = rig.track(
        "a.sxtone",
        &sxtone::write_file(&[sxtone::Subsong {
            period_at_48k: 96,
            amplitude: 0.5,
        }]),
    );
    let second = counting(8_000);
    let second_track = rig.track("b.sxpcm", &pcm(RATE, &second));
    rig.engine.play(first_track);
    rig.play_frames(5_000);

    rig.engine.play(second_track);
    rig.play_until(|rig| rig.heard().len() == 2);
    let heard_so_far = rig.engine.position().unwrap().1 as usize;
    let rest = rig.play_to_the_end();

    // The first frames are still inside the fade-in and are left out.
    let expected = as_f32(&second[heard_so_far * 2..]);
    assert_eq!(
        first_difference(&rest[RAMP_FRAMES * 2..], &expected[RAMP_FRAMES * 2..]),
        None
    );
}

// nornheim: SOFT-16
#[test]
fn stopping_ends_the_audio_and_leaves_no_position() {
    let mut rig = rig();
    let track = rig.track(
        "a.sxtone",
        &sxtone::write_file(&[sxtone::Subsong {
            period_at_48k: 96,
            amplitude: 0.5,
        }]),
    );
    rig.engine.play(track);
    rig.play_frames(5_000);

    rig.engine.stop();
    rig.play_to_the_end();

    assert_eq!(rig.engine.position(), None);
}

// nornheim: SOFT-16
#[test]
fn track_that_cannot_be_opened_is_reported_as_failed_with_the_reason() {
    let mut rig = rig();
    let track = rig.track("notes.txt", b"just text");

    rig.engine.play(track);
    rig.play_until(|rig| {
        rig.events
            .iter()
            .any(|event| matches!(event, EngineEvent::TrackFailed { .. }))
    });

    assert!(rig.events.contains(&EngineEvent::TrackFailed {
        track: 1,
        decoder: None,
        failure: TrackFailure::NoDecoder,
    }));
}

// nornheim: SOFT-15/AC14
#[test]
fn underrun_while_a_slow_decoder_is_behind_is_put_down_to_that_decoder() {
    let mut rig = rig_with(
        vec![
            ParamValue::Choice(faulty_decoder::Mode::Slow.choice()),
            ParamValue::Integer(40_000),
            ParamValue::Integer(0),
        ],
        Duration::from_secs(120),
    );
    let track = rig.track("a.sxfault", b"");
    rig.engine.play(track);

    // The device takes audio as fast as it is given any, which a decoder
    // slower than real time cannot keep up with.
    let deadline = Instant::now() + WAIT;
    let cause = loop {
        assert!(
            Instant::now() < deadline,
            "no underrun; events: {:?}",
            rig.events
        );
        rig.device_takes_a_block();
        let blamed_on_a_decoder = rig.events.iter().rev().find_map(|event| match event {
            EngineEvent::Underrun { cause } if matches!(cause, UnderrunCause::Decoder { .. }) => {
                Some(cause.clone())
            }
            _ => None,
        });
        if let Some(cause) = blamed_on_a_decoder {
            break cause;
        }
        std::thread::sleep(Duration::from_millis(2));
    };

    assert_eq!(
        cause,
        UnderrunCause::Decoder {
            decoder: Fixture::FaultyDecoder.id().to_owned()
        }
    );
}

// nornheim: SOFT-17/AC5
#[test]
fn device_that_has_changed_is_opened_again() {
    let mut rig = rig();

    rig.device_changes();

    assert_eq!(rig.host.opens.get(), 2);
}

// nornheim: SOFT-17/AC6
#[test]
fn reopening_a_device_with_the_same_format_is_reported_as_unchanged() {
    let mut rig = rig();

    rig.device_changes();

    assert_eq!(
        rig.reopened(),
        [&EngineEvent::OutputReopened {
            format: PipelineFormat {
                sample_rate: RATE,
                channels: 2,
            },
            format_changed: false,
        }]
    );
}

// nornheim: SOFT-17/AC6
#[test]
fn reopening_a_device_at_another_rate_is_reported_as_changed_with_the_new_format() {
    let mut rig = rig();
    rig.host.format.set(OutputFormat {
        sample_rate: 44_100,
        ..DEVICE_FORMAT
    });

    rig.device_changes();

    assert_eq!(
        rig.reopened(),
        [&EngineEvent::OutputReopened {
            format: PipelineFormat {
                sample_rate: 44_100,
                channels: 2,
            },
            format_changed: true,
        }]
    );
}

// nornheim: SOFT-17/AC6
#[test]
fn playback_is_on_hold_after_a_reopen_until_told_to_carry_on() {
    let mut rig = rig();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);
    rig.play_frames(5_000);
    rig.device_changes();

    for _ in 0..50 {
        rig.device_takes_a_block();
        std::thread::sleep(Duration::from_millis(2));
    }

    assert_eq!(rig.engine.frames_played(), 0);
}

// nornheim: SOFT-17/AC5
#[test]
fn playback_carries_on_from_the_position_it_had_reached() {
    let mut rig = rig();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);
    rig.play_frames(5_000);
    let reached = rig.engine.position().unwrap().1;
    rig.device_changes();

    rig.engine.carry_on();
    rig.play_until(|rig| rig.heard().len() == 2);

    assert_eq!(
        rig.heard()[1],
        EngineEvent::TrackStarted {
            track: 1,
            position: reached
        }
    );
}

// nornheim: SOFT-17/AC5
#[test]
fn audio_after_carrying_on_is_the_file_from_the_position_reached() {
    let mut rig = rig();
    let samples = counting(40_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));
    rig.engine.play(track);
    rig.play_frames(5_000);
    let reached = rig.engine.position().unwrap().1 as usize;
    rig.device_changes();

    rig.engine.carry_on();
    let rest = rig.play_to_the_end();

    assert_eq!(
        first_difference(&rest, &as_f32(&samples[reached * 2..])),
        None
    );
}

// nornheim: SOFT-17
#[test]
fn track_set_as_next_still_follows_after_a_reopen() {
    let mut rig = rig();
    let first_track = rig.track("a.sxpcm", &pcm(RATE, &counting(30_000)));
    let second_track = rig.track("b.sxpcm", &pcm(RATE, &counting(4_000)));
    rig.engine.play(first_track);
    rig.engine.set_next(Some(second_track));
    rig.play_frames(5_000);
    rig.device_changes();

    rig.engine.carry_on();
    rig.play_to_the_end();

    assert_eq!(
        rig.heard()[2..],
        [
            EngineEvent::TrackBoundary { from: 1, to: 2 },
            EngineEvent::EndOfAudio,
        ]
    );
}

// nornheim: SOFT-17/AC6
#[test]
fn slots_of_the_chain_are_handed_back_when_the_device_is_reopened() {
    let mut rig = rig();
    let slot = rig.gain_slot(7, 1.0);
    let update = Box::new(ChainUpdate {
        entries: vec![UpdateEntry {
            id: 7,
            bypassed: false,
            slot: Some(slot),
        }],
    });
    assert!(rig.engine.set_chain(update).is_ok());
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(30_000)));
    rig.engine.play(track);
    rig.play_frames(2_000);

    rig.device_changes();

    let slots: Vec<u64> = rig
        .engine
        .take_retired()
        .into_iter()
        .filter_map(|retired| match retired {
            Retired::Slot(slot) => Some(slot.id),
            Retired::Update(_) => None,
        })
        .collect();
    assert_eq!(slots, [7]);
}

// nornheim: SOFT-17
#[test]
fn volume_set_before_a_reopen_applies_after_it() {
    let mut rig = rig();
    let samples = counting(20_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));
    rig.engine.set_volume(0.5);
    rig.device_changes();

    rig.engine.play(track);
    let played = rig.play_to_the_end();

    let expected: Vec<f32> = as_f32(&samples).iter().map(|sample| sample * 0.5).collect();
    assert_eq!(first_difference(&played, &expected), None);
}

// nornheim: SOFT-17/AC7
#[test]
fn device_that_cannot_be_opened_again_is_reported_with_the_reason() {
    let mut rig = rig();
    rig.host.unavailable.set(true);

    rig.device_changes();

    assert_eq!(
        rig.reopened(),
        [&EngineEvent::DeviceUnavailable {
            reason: DeviceError::NoDevice
        }]
    );
}

// nornheim: SOFT-17
#[test]
fn engine_without_a_device_has_no_position_and_no_format() {
    let mut rig = rig();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);
    rig.play_frames(5_000);
    rig.host.unavailable.set(true);

    rig.device_changes();

    assert_eq!((rig.engine.position(), rig.engine.format()), (None, None));
}

// nornheim: SOFT-17/AC7
#[test]
fn retrying_opens_the_device_once_it_is_back() {
    let mut rig = rig();
    rig.host.unavailable.set(true);
    rig.device_changes();
    rig.host.unavailable.set(false);

    rig.engine.retry_device();
    rig.poll();

    assert!(matches!(
        rig.reopened().last(),
        Some(EngineEvent::OutputReopened { .. })
    ));
}

// nornheim: SOFT-17/AC5, SOFT-17/AC7
#[test]
fn playback_carries_on_after_the_device_was_away_from_the_position_it_had_reached() {
    let mut rig = rig();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);
    rig.play_frames(5_000);
    let reached = rig.engine.position().unwrap().1;
    rig.host.unavailable.set(true);
    rig.device_changes();
    rig.host.unavailable.set(false);
    rig.engine.retry_device();

    rig.engine.carry_on();
    rig.play_until(|rig| rig.heard().len() == 2);

    assert_eq!(
        rig.heard()[1],
        EngineEvent::TrackStarted {
            track: 1,
            position: reached
        }
    );
}

// nornheim: SOFT-17/AC1
#[test]
fn device_chosen_is_the_one_asked_for_when_it_is_opened() {
    let mut rig = rig();

    rig.engine
        .select_device(DeviceChoice::Id("headphones".into()));

    assert_eq!(
        rig.host.choices.borrow().as_slice(),
        [DeviceChoice::Default, DeviceChoice::Id("headphones".into())]
    );
}

// nornheim: SOFT-17/AC7
#[test]
fn engine_does_not_start_when_no_device_can_be_opened() {
    let directory = TempDir::new().unwrap();
    let runtime = Arc::new(PluginRuntime::new(wasm_engine::new().unwrap()).unwrap());
    let host = HostHandles::new();
    host.unavailable.set(true);

    let result = Engine::start(config(
        &host,
        &runtime,
        decoders(&runtime, &directory),
        Vec::new(),
        IDLE,
    ));

    assert_eq!(result.err(), Some(DeviceError::NoDevice));
}

// nornheim: SOFT-18/AC1
#[test]
fn tap_holds_the_audio_the_device_was_last_given() {
    let mut rig = rig();
    let samples = counting(60_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));
    rig.engine.set_volume(0.25);
    rig.engine.play(track);

    rig.play_frames(5_000);

    // The device's last block was all audio, and the tap has it as it was
    // before the volume.
    let played = rig.engine.frames_played() as usize;
    let tapped = rig.engine.tap().unwrap().read_latest(DEVICE_BLOCK).unwrap();
    assert_eq!(
        first_difference(
            &tapped.samples,
            &as_f32(&samples[(played - DEVICE_BLOCK) * 2..played * 2])
        ),
        None
    );
}

// nornheim: SOFT-12/AC7
#[test]
fn device_is_closed_once_the_audio_has_ended_and_the_idle_period_has_passed() {
    let mut rig = rig_closing_when_idle();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(20_000)));
    rig.engine.play(track);
    rig.play_to_the_end();

    rig.idle_for_twice_the_idle_period();

    assert_eq!(rig.host.streams.get(), 0);
}

// nornheim: SOFT-12/AC7
#[test]
fn device_of_an_engine_that_has_played_nothing_is_closed_after_the_idle_period() {
    let mut rig = rig_closing_when_idle();

    rig.idle_for_twice_the_idle_period();

    assert_eq!(rig.host.streams.get(), 0);
}

// nornheim: SOFT-12/AC7
#[test]
fn device_is_closed_once_playback_has_been_stopped_for_the_idle_period() {
    let mut rig = rig_closing_when_idle();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);
    rig.play_frames(5_000);
    rig.engine.stop();

    rig.idle_for_twice_the_idle_period();

    assert_eq!(rig.host.streams.get(), 0);
}

// nornheim: SOFT-12/AC7
#[test]
fn device_stays_open_while_a_track_is_paused_for_longer_than_the_idle_period() {
    let mut rig = rig_closing_when_idle();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);
    rig.play_frames(5_000);
    rig.engine.pause();

    rig.idle_for_twice_the_idle_period();

    assert_eq!(rig.host.streams.get(), 1);
}

// nornheim: SOFT-12/AC7
#[test]
fn track_played_after_the_device_was_closed_reaches_the_device_bit_for_bit() {
    let mut rig = rig_closing_when_idle();
    let first = rig.track("a.sxpcm", &pcm(RATE, &counting(20_000)));
    rig.engine.play(first);
    rig.play_to_the_end();
    rig.idle_until_the_device_is_closed();
    rig.events.clear();
    let samples: Vec<i32> = counting(20_000).into_iter().rev().collect();
    let second = rig.track("b.sxpcm", &pcm(RATE, &samples));

    rig.engine.play(second);
    let played = rig.play_to_the_end();

    assert_eq!(first_difference(&played, &as_f32(&samples)), None);
}

// nornheim: SOFT-12/AC7
#[test]
fn device_closed_for_being_idle_is_opened_again_without_a_report_of_a_reopened_output() {
    let mut rig = rig_closing_when_idle();
    rig.idle_until_the_device_is_closed();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(20_000)));

    rig.engine.play(track);
    rig.play_to_the_end();

    assert_eq!(rig.reopened(), Vec::<&EngineEvent>::new());
}

// nornheim: SOFT-12/AC7
#[test]
fn chain_given_before_the_device_was_closed_still_delays_the_position_by_its_latency() {
    let mut rig = rig_closing_when_idle();
    let slot = rig.gain_slot(1, 1.0);
    let update = Box::new(ChainUpdate {
        entries: vec![UpdateEntry {
            id: 1,
            bypassed: false,
            slot: Some(slot),
        }],
    });
    assert!(rig.engine.set_chain(update).is_ok());
    rig.idle_until_the_device_is_closed();
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);

    rig.play_frames(5_000);

    assert_eq!(
        rig.engine.position(),
        Some((1, rig.engine.frames_played() - gain::LATENCY_FRAMES as u64))
    );
}

// nornheim: SOFT-17/AC6
#[test]
fn device_found_at_another_rate_when_opened_after_being_idle_is_reported_as_changed() {
    let mut rig = rig_closing_when_idle();
    rig.idle_until_the_device_is_closed();
    rig.host.format.set(OutputFormat {
        sample_rate: 44_100,
        ..DEVICE_FORMAT
    });
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(20_000)));

    rig.engine.play(track);
    rig.poll();

    assert_eq!(
        rig.reopened(),
        [&EngineEvent::OutputReopened {
            format: PipelineFormat {
                sample_rate: 44_100,
                channels: 2,
            },
            format_changed: true,
        }]
    );
}

// nornheim: SOFT-17/AC5
#[test]
fn track_played_when_the_device_has_another_rate_starts_once_told_to_carry_on() {
    let mut rig = rig_closing_when_idle();
    rig.idle_until_the_device_is_closed();
    rig.host.format.set(OutputFormat {
        sample_rate: 44_100,
        ..DEVICE_FORMAT
    });
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(20_000)));
    rig.engine.play(track);
    rig.poll();

    rig.engine.carry_on();
    rig.play_until(|rig| !rig.heard().is_empty());

    assert_eq!(
        rig.heard()[0],
        EngineEvent::TrackStarted {
            track: 1,
            position: 0
        }
    );
}

// nornheim: SOFT-64/AC1
#[test]
fn file_reaches_the_device_bit_for_bit_with_a_stretcher_chosen_and_the_rate_unchanged() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    let samples = counting(20_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));

    rig.engine.play(track);
    let played = rig.play_to_the_end();

    assert_eq!(first_difference(&played, &as_f32(&samples)), None);
}

// nornheim: SOFT-64/AC2
#[test]
fn file_at_double_tempo_reaches_the_device_as_the_stretcher_gives_it() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    rig.engine.set_rate(2.0, 1.0);
    let samples = counting(20_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));

    rig.engine.play(track);
    let played = rig.play_to_the_end();

    assert_eq!(
        first_difference(&played, &stretched(&as_f32(&samples), 2.0)),
        None
    );
}

// nornheim: SOFT-64/AC2
#[test]
fn rate_set_without_a_stretcher_leaves_the_file_as_it_is() {
    let mut rig = rig();
    rig.engine.set_rate(2.0, 1.0);
    let samples = counting(20_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));

    rig.engine.play(track);
    let played = rig.play_to_the_end();

    assert_eq!(first_difference(&played, &as_f32(&samples)), None);
}

// nornheim: SOFT-64/AC3
#[test]
fn position_at_double_tempo_is_twice_the_frames_the_device_has_taken() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    rig.engine.set_rate(2.0, 1.0);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);

    rig.play_frames(5_000);

    assert_eq!(
        rig.engine.position(),
        Some((1, rig.engine.frames_played() * 2))
    );
}

// nornheim: SOFT-64/AC3
#[test]
fn position_at_half_tempo_is_half_the_frames_the_device_has_taken() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    rig.engine.set_rate(0.5, 1.0);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);

    rig.play_frames(5_000);

    assert_eq!(
        rig.engine.position(),
        Some((1, rig.engine.frames_played().div_ceil(2)))
    );
}

// nornheim: SOFT-64/AC4
#[test]
fn gapless_transition_at_a_tempo_is_reported_as_a_boundary_between_the_two_tracks() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    rig.engine.set_rate(2.0, 1.0);
    let first_track = rig.track("a.sxpcm", &pcm(RATE, &counting(20_000)));
    let second_track = rig.track("b.sxpcm", &pcm(RATE, &counting(8_000)));

    rig.engine.play(first_track);
    rig.engine.set_next(Some(second_track));
    rig.play_to_the_end();

    assert_eq!(
        rig.heard(),
        [
            EngineEvent::TrackStarted {
                track: 1,
                position: 0
            },
            EngineEvent::TrackBoundary { from: 1, to: 2 },
            EngineEvent::EndOfAudio,
        ]
    );
}

// nornheim: SOFT-64/AC4
#[test]
fn position_in_the_track_that_follows_at_a_tempo_counts_from_its_first_frame() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    rig.engine.set_rate(2.0, 1.0);
    let first_track = rig.track("a.sxpcm", &pcm(RATE, &counting(20_000)));
    let second_track = rig.track("b.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(first_track);
    rig.engine.set_next(Some(second_track));
    rig.play_until(|rig| rig.heard().len() == 2);

    rig.play_frames(3_000);

    // The first track took 10 000 frames of the stream at double tempo.
    assert_eq!(
        rig.engine.position(),
        Some((2, (rig.engine.frames_played() - 10_000) * 2))
    );
}

// nornheim: SOFT-64/AC5
#[test]
fn two_tracks_at_a_tempo_reach_the_device_as_the_stretcher_gives_their_audio_joined() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    rig.engine.set_rate(0.5, 1.0);
    let first_samples = counting(20_001);
    let second_samples: Vec<i32> = counting(8_000).into_iter().rev().collect();
    let first_track = rig.track("a.sxpcm", &pcm(RATE, &first_samples));
    let second_track = rig.track("b.sxpcm", &pcm(RATE, &second_samples));

    rig.engine.play(first_track);
    rig.engine.set_next(Some(second_track));
    let played = rig.play_to_the_end();

    let joined = [first_samples, second_samples].concat();
    assert_eq!(
        first_difference(&played, &stretched(&as_f32(&joined), 0.5)),
        None
    );
}

// nornheim: SOFT-64/AC6
#[test]
fn seek_at_a_tempo_is_reported_as_the_track_starting_at_the_position_sought() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    rig.engine.set_rate(2.0, 1.0);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);
    rig.play_frames(5_000);

    rig.engine.seek(40_000);
    rig.play_until(|rig| rig.heard().len() == 2);

    assert_eq!(
        rig.heard()[1],
        EngineEvent::TrackStarted {
            track: 1,
            position: 40_000
        }
    );
}

// nornheim: SOFT-64/AC6
#[test]
fn audio_after_a_seek_at_a_tempo_is_the_stretched_file_from_the_position_sought() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    rig.engine.set_rate(2.0, 1.0);
    let samples = counting(60_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));
    rig.engine.play(track);
    rig.play_frames(5_000);
    rig.engine.seek(40_000);
    rig.play_until(|rig| rig.engine.buffered_frames() == 0 || rig.heard().len() == 2);

    let after =
        rig.play_until(|rig| rig.heard().len() == 2 && rig.engine.position().unwrap().1 > 42_000);

    // The last 200 frames heard are every other frame of the file up to
    // where the position now stands, and the fade-in is long over.
    let position = rig.engine.position().unwrap().1 as usize;
    let expected: Vec<f32> = (position - 400..position)
        .step_by(2)
        .flat_map(|frame| as_f32(&samples[frame * 2..frame * 2 + 2]))
        .collect();
    assert_eq!(
        first_difference(&after[after.len() - 400..], &expected),
        None
    );
}

// nornheim: SOFT-64/AC7
#[test]
fn audio_a_stretcher_holds_back_reaches_the_device_before_the_end_of_audio() {
    let mut rig = rig();
    rig.use_the_stretcher(3_000);
    rig.engine.set_rate(2.0, 1.0);
    let samples = counting(20_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));

    rig.engine.play(track);
    let played = rig.play_to_the_end();

    assert_eq!(
        first_difference(&played, &stretched(&as_f32(&samples), 2.0)),
        None
    );
}

// nornheim: SOFT-64/AC8
#[test]
fn change_of_rate_while_playing_carries_on_from_the_position_reached() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);
    rig.play_frames(5_000);
    let reached = rig.engine.position().unwrap().1;

    rig.engine.set_rate(2.0, 1.0);
    rig.play_until(|rig| rig.heard().len() == 2);

    assert_eq!(
        rig.heard()[1],
        EngineEvent::TrackStarted {
            track: 1,
            position: reached
        }
    );
}

// nornheim: SOFT-64/AC8
#[test]
fn position_after_a_change_of_rate_moves_at_the_new_tempo() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(200_000)));
    rig.engine.play(track);
    rig.play_frames(5_000);
    rig.engine.set_rate(2.0, 1.0);
    rig.play_until(|rig| rig.heard().len() == 2);
    let played_at_start = rig.engine.frames_played();
    let position_at_start = rig.engine.position().unwrap().1;

    rig.play_frames(3_000);

    assert_eq!(
        rig.engine.position().unwrap().1 - position_at_start,
        (rig.engine.frames_played() - played_at_start) * 2
    );
}

// nornheim: SOFT-64/AC8
#[test]
fn first_audio_after_a_change_of_rate_is_faded_in() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    // A file of one value, so that the fade is all that changes the audio.
    let track = rig.track("a.sxpcm", &pcm(RATE, &vec![16_384; 400_000]));
    rig.engine.play(track);
    rig.play_frames(5_000);
    rig.engine.set_rate(2.0, 1.0);
    rig.play_until(|rig| rig.engine.buffered_frames() == 0 || rig.heard().len() == 2);

    let after = rig.play_until(|rig| rig.heard().len() == 2 && rig.engine.frames_played() > 20_000);

    let quietest = after.iter().fold(f32::MAX, |low, sample| low.min(*sample));
    assert!(
        quietest < 0.25 && after[after.len() - 1] == 0.5,
        "the quietest sample was {quietest}, the last {}",
        after[after.len() - 1]
    );
}

// nornheim: SOFT-64/AC9
#[test]
fn track_set_as_next_before_a_change_of_rate_still_follows_after_it() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    let first_track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    let second_track = rig.track("b.sxpcm", &pcm(RATE, &counting(4_000)));
    rig.engine.play(first_track);
    rig.engine.set_next(Some(second_track));
    rig.play_frames(5_000);

    rig.engine.set_rate(2.0, 1.0);
    rig.play_to_the_end();

    assert_eq!(
        rig.heard()[2..],
        [
            EngineEvent::TrackBoundary { from: 1, to: 2 },
            EngineEvent::EndOfAudio
        ]
    );
}

// nornheim: SOFT-64/AC8
#[test]
fn rate_that_is_already_set_leaves_what_is_playing_as_it_is() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    rig.engine.set_rate(2.0, 1.0);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(20_000)));
    rig.engine.play(track);
    rig.play_frames(2_000);

    rig.engine.set_rate(2.0, 1.0);
    rig.play_to_the_end();

    assert_eq!(
        rig.heard(),
        [
            EngineEvent::TrackStarted {
                track: 1,
                position: 0
            },
            EngineEvent::EndOfAudio,
        ]
    );
}

// nornheim: SOFT-65/AC3
#[test]
fn stretcher_that_breaks_its_contract_is_reported_with_its_plugin_and_the_reason() {
    let mut rig = rig();
    rig.use_the_faulty_stretcher(faulty_stretcher::Mode::PositionBeyond, 0, 0);
    rig.engine.set_rate(2.0, 1.0);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(4_096)));

    rig.engine.play(track);
    rig.play_to_the_end();

    assert_eq!(
        rig.stretcher_failures(),
        [&EngineEvent::StretcherFailed {
            plugin: Fixture::FaultyStretcher.id().to_owned(),
            reason: format!(
                "the stretcher returned a malformed block: a position of {}, when it has been given 4096 frames of input",
                4096.0 + faulty_stretcher::BEYOND_BY
            ),
        }]
    );
}

// nornheim: SOFT-65/AC1
#[test]
fn playback_goes_on_unstretched_from_the_place_in_the_file_where_the_stretcher_trapped() {
    let mut rig = rig();
    rig.use_the_faulty_stretcher(faulty_stretcher::Mode::Trap, 0, 8_192);
    rig.engine.set_rate(2.0, 1.0);
    let samples = counting(30_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));

    rig.engine.play(track);
    let played = rig.play_to_the_end();

    // The first 8192 frames at double tempo, then the file as it is.
    let all = as_f32(&samples);
    let expected = [stretched(&all[..8_192 * 2], 2.0), all[8_192 * 2..].to_vec()].concat();
    assert_eq!(first_difference(&played, &expected), None);
}

// nornheim: SOFT-65/AC1
#[test]
fn track_is_reported_as_going_on_from_the_place_where_the_stretcher_failed() {
    let mut rig = rig();
    rig.use_the_faulty_stretcher(faulty_stretcher::Mode::Trap, 0, 8_192);
    rig.engine.set_rate(2.0, 1.0);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(30_000)));

    rig.engine.play(track);
    rig.play_to_the_end();

    assert_eq!(
        rig.heard(),
        [
            EngineEvent::TrackStarted {
                track: 1,
                position: 0
            },
            EngineEvent::TrackStarted {
                track: 1,
                position: 8_192
            },
            EngineEvent::EndOfAudio,
        ]
    );
}

// nornheim: SOFT-65/AC1
#[test]
fn position_after_the_stretcher_failed_moves_at_the_files_own_tempo() {
    let mut rig = rig();
    rig.use_the_faulty_stretcher(faulty_stretcher::Mode::Trap, 0, 8_192);
    rig.engine.set_rate(2.0, 1.0);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);
    rig.play_until(|rig| rig.heard().len() == 2);

    rig.play_frames(3_000);

    // 8192 frames of the file were heard in 4096 frames; the rest one for
    // one.
    assert_eq!(
        rig.engine.position(),
        Some((1, 8_192 + rig.engine.frames_played() - 4_096))
    );
}

// nornheim: SOFT-65/AC4
#[test]
fn rate_is_not_in_effect_once_the_stretcher_has_failed() {
    let mut rig = rig();
    rig.use_the_faulty_stretcher(faulty_stretcher::Mode::Trap, 0, 0);
    rig.engine.set_rate(2.0, 1.0);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(20_000)));

    rig.engine.play(track);
    rig.play_to_the_end();

    assert!(!rig.engine.rate_in_effect());
}

// nornheim: SOFT-65/AC4
#[test]
fn rate_set_with_a_stretcher_that_works_is_in_effect() {
    let mut rig = rig();
    rig.use_the_stretcher(0);
    rig.engine.set_rate(2.0, 1.0);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(20_000)));

    rig.engine.play(track);
    rig.play_to_the_end();

    assert!(rig.engine.rate_in_effect());
}

// nornheim: SOFT-65/AC4
#[test]
fn rate_set_without_a_stretcher_is_not_in_effect() {
    let mut rig = rig();

    rig.engine.set_rate(2.0, 1.0);

    assert!(!rig.engine.rate_in_effect());
}

// nornheim: SOFT-65/AC4
#[test]
fn rate_set_again_after_the_stretcher_failed_is_in_effect_until_it_fails_again() {
    let mut rig = rig();
    rig.use_the_faulty_stretcher(faulty_stretcher::Mode::Trap, 0, 0);
    rig.engine.set_rate(2.0, 1.0);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(20_000)));
    rig.engine.play(track);
    rig.play_to_the_end();

    rig.engine.set_rate(2.0, 1.0);

    assert!(rig.engine.rate_in_effect());
}

// nornheim: SOFT-65/AC6
#[test]
fn track_played_after_the_stretcher_failed_reaches_the_device_bit_for_bit() {
    let mut rig = rig();
    rig.use_the_faulty_stretcher(faulty_stretcher::Mode::Trap, 0, 0);
    rig.engine.set_rate(2.0, 1.0);
    let first = rig.track("a.sxpcm", &pcm(RATE, &counting(10_000)));
    rig.engine.play(first);
    rig.play_to_the_end();
    rig.events.clear();
    let samples: Vec<i32> = counting(20_000).into_iter().rev().collect();
    let second = rig.track("b.sxpcm", &pcm(RATE, &samples));

    rig.engine.play(second);
    let played = rig.play_to_the_end();

    assert_eq!(first_difference(&played, &as_f32(&samples)), None);
}

// nornheim: SOFT-65/AC5
#[test]
fn underrun_while_a_slow_stretcher_is_behind_is_put_down_to_that_stretcher() {
    let mut rig = rig();
    rig.use_the_faulty_stretcher(faulty_stretcher::Mode::Slow, 60_000, 0);
    rig.engine.set_rate(2.0, 1.0);
    let track = rig.track(
        "a.sxtone",
        &sxtone::write_file(&[sxtone::Subsong {
            period_at_48k: 96,
            amplitude: 0.5,
        }]),
    );
    rig.engine.play(track);

    // The device takes audio as fast as it is given any, which a stretcher
    // slower than real time cannot keep up with.
    let deadline = Instant::now() + WAIT;
    let cause = loop {
        assert!(
            Instant::now() < deadline,
            "no underrun; events: {:?}",
            rig.events
        );
        rig.device_takes_a_block();
        let blamed_on_a_stretcher = rig.events.iter().rev().find_map(|event| match event {
            EngineEvent::Underrun { cause } if matches!(cause, UnderrunCause::Stretcher { .. }) => {
                Some(cause.clone())
            }
            _ => None,
        });
        if let Some(cause) = blamed_on_a_stretcher {
            break cause;
        }
        std::thread::sleep(Duration::from_millis(2));
    };

    assert_eq!(
        cause,
        UnderrunCause::Stretcher {
            plugin: Fixture::FaultyStretcher.id().to_owned()
        }
    );
}

// nornheim: SOFT-64/AC1
#[test]
fn stretcher_set_while_a_track_plays_at_the_files_own_rate_leaves_it_playing_as_it_is() {
    let mut rig = rig();
    let samples = counting(60_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));
    rig.engine.play(track);
    let mut played = rig.play_frames(5_000);

    rig.use_the_stretcher(0);
    played.extend(rig.play_to_the_end());

    assert_eq!(first_difference(&played, &as_f32(&samples)), None);
}

// nornheim: SOFT-64/AC1
#[test]
fn rate_set_without_a_stretcher_while_a_track_plays_leaves_it_playing_as_it_is() {
    let mut rig = rig();
    let samples = counting(60_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));
    rig.engine.play(track);
    let mut played = rig.play_frames(5_000);

    rig.engine.set_rate(2.0, 1.0);
    played.extend(rig.play_to_the_end());

    assert_eq!(first_difference(&played, &as_f32(&samples)), None);
}

// Effects that change how fast audio plays.

/// What the rate fixture makes of `samples`, stereo with the channels of
/// each frame next to each other, at `tempo`.
fn at_tempo(samples: &[f32], tempo: f64) -> Vec<f32> {
    let planar: Vec<f32> = (0..2)
        .flat_map(|channel| samples.iter().skip(channel).step_by(2).copied())
        .collect();
    let made = rate::whole(&planar, 2, tempo);
    let count = made.len() / 2;
    (0..count)
        .flat_map(|frame| [made[frame], made[count + frame]])
        .collect()
}

// nornheim: SOFT-74/AC1
#[test]
fn track_played_through_an_effect_at_double_tempo_is_heard_as_the_effect_makes_it() {
    let mut rig = rig();
    rig.play_at(2.0);
    let samples = counting(40_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));

    rig.engine.play(track);
    let played = rig.play_to_the_end();

    assert_eq!(
        first_difference(&played, &at_tempo(&as_f32(&samples), 2.0)),
        None
    );
}

// nornheim: SOFT-74/AC1
#[test]
fn track_played_through_an_effect_at_half_tempo_is_heard_as_the_effect_makes_it() {
    let mut rig = rig();
    rig.play_at(0.5);
    let samples = counting(20_000);
    let track = rig.track("a.sxpcm", &pcm(RATE, &samples));

    rig.engine.play(track);
    let played = rig.play_to_the_end();

    assert_eq!(
        first_difference(&played, &at_tempo(&as_f32(&samples), 0.5)),
        None
    );
}

// nornheim: SOFT-74/AC3
#[test]
fn position_through_an_effect_at_double_tempo_is_twice_the_frames_the_device_has_taken() {
    let mut rig = rig();
    rig.play_at(2.0);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(120_000)));
    rig.engine.play(track);

    rig.play_frames(5_000);

    assert_eq!(
        rig.engine.position(),
        Some((1, 2 * rig.engine.frames_played()))
    );
}

// nornheim: SOFT-74/AC3
#[test]
fn position_through_an_effect_at_half_tempo_is_half_the_frames_the_device_has_taken() {
    let mut rig = rig();
    rig.play_at(0.5);
    let track = rig.track("a.sxpcm", &pcm(RATE, &counting(60_000)));
    rig.engine.play(track);

    rig.play_frames(5_000);

    assert_eq!(
        rig.engine.position(),
        Some((1, rig.engine.frames_played() / 2))
    );
}

// nornheim: SOFT-74/AC4
#[test]
fn next_track_through_an_effect_at_double_tempo_follows_the_current_one_without_a_gap() {
    let mut rig = rig();
    rig.play_at(2.0);
    let (first, second) = (counting(30_000), counting(18_000));
    let first_track = rig.track("a.sxpcm", &pcm(RATE, &first));
    let second_track = rig.track("b.sxpcm", &pcm(RATE, &second));

    rig.engine.play(first_track);
    rig.engine.set_next(Some(second_track));
    let played = rig.play_to_the_end();

    let both = [as_f32(&first), as_f32(&second)].concat();
    assert_eq!(first_difference(&played, &at_tempo(&both, 2.0)), None);
}

// nornheim: SOFT-74/AC4
#[test]
fn next_track_through_an_effect_at_double_tempo_starts_when_half_the_current_one_has_been_heard() {
    let mut rig = rig();
    rig.play_at(2.0);
    let first_track = rig.track("a.sxpcm", &pcm(RATE, &counting(30_000)));
    let second_track = rig.track("b.sxpcm", &pcm(RATE, &counting(18_000)));
    rig.engine.play(first_track);
    rig.engine.set_next(Some(second_track));

    rig.play_until(|rig| {
        rig.events
            .iter()
            .any(|event| matches!(event, EngineEvent::TrackBoundary { .. }))
    });

    // The boundary is seen with the block that holds it, of 512 frames.
    let heard = rig.engine.frames_played();
    assert!(
        (15_000..15_000 + 1024).contains(&heard),
        "the boundary was reported with {heard} frames played"
    );
}
