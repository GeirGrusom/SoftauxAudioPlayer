//! Measuring how loud the library's tracks are, in the background.
//!
//! Design: "Loudness Measurement Design" in Nornheim Architect.
//!
//! A track without ReplayGain tags is played at the level of the others by
//! what is measured of it here. Measuring a track means decoding all of
//! it, which is far more than anything else the Library does. So it is
//! done on one thread, one file at a time, and only while volume
//! normalization is on. What is measured is written as it is measured:
//! the work can stop at any file and go on later, and is asked of the
//! database each time, so that nothing is kept here of how far it has
//! come.

use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use softaux_loudness::{METHOD, Meter};
use softaux_plugin_host::decoder::{OpenConfig, SourceHint};
use softaux_plugin_host::decoders::Decoders;
use softaux_plugin_host::io::Source;
use softaux_plugin_host::sandbox::PluginRuntime;
use thread_priority::{ThreadPriority, set_current_thread_priority};

use crate::database::measured::{Measured, Measuring, Piece, Progress};
use crate::database::writer::Writer;
use crate::database::{Change, Reader, Stored};
use crate::metadata::TrackMetadata;
use crate::source::{ItemKey, local};
use crate::tags::{DecoderParams, TagSource};
use crate::track::TrackRef;

/// The shortest time between two reports of how far measuring has come.
pub const PROGRESS_EVERY: Duration = Duration::from_millis(250);

/// How long the worker waits before it looks again for a database that
/// could not be asked.
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(1);

/// How many tracks are asked of the database at a time.
const BATCH: usize = 64;

/// Finding out how far measuring has come goes through the whole library.
/// It may take no more than one part in this many of the worker's time.
const PROGRESS_SHARE: u32 = 20;

/// Frames asked of a decoder at a time.
const DECODE_FRAMES: u32 = 16_384;

/// Some of a track's audio, as a decoder gives it.
pub struct Audio<'a> {
    pub sample_rate: u32,
    pub channels: usize,
    /// One channel's samples after another's.
    pub block: &'a [f32],
}

/// Gives the audio of tracks. The Library measures through this, so that
/// its worker can be tested without plugins.
pub trait AudioSource: Send + Sync {
    /// Decodes a track from its start to its end, handing each block to
    /// `take` as it comes. `take` answers whether to go on: when it says
    /// no, decoding stops there, which is not an error. An error is a
    /// track that could not be decoded to its end.
    fn decode(
        &self,
        track: &TrackRef,
        take: &mut dyn FnMut(Audio<'_>) -> bool,
    ) -> Result<(), String>;
}

/// Decodes a file with the decoder plugin chosen for it. One instance is
/// made for a file and dropped after.
pub struct DecoderAudio {
    pub runtime: Arc<PluginRuntime>,
    pub decoders: Arc<RwLock<Decoders>>,
    pub params: DecoderParams,
}

impl AudioSource for DecoderAudio {
    fn decode(
        &self,
        track: &TrackRef,
        take: &mut dyn FnMut(Audio<'_>) -> bool,
    ) -> Result<(), String> {
        let hint = SourceHint {
            extension: track
                .path
                .extension()
                .and_then(|extension| extension.to_str())
                .map(str::to_lowercase),
            media_type: None,
        };
        let config = OpenConfig {
            // What a decoder that synthesizes its audio is asked to make.
            // A file with audio of its own comes as it is.
            output_sample_rate: 48_000,
            output_channels: 2,
            subsong: track.subsong,
            metadata_only: false,
        };
        let mut opened = {
            // Held for the opening only: a decode of minutes of audio
            // does not keep the plugins from being changed.
            let decoders = self.decoders.read().unwrap_or_else(PoisonError::into_inner);
            decoders
                .open(
                    &self.runtime,
                    &|| Ok(Box::new(File::open(&track.path)?) as Box<dyn Source>),
                    &hint,
                    config,
                    &|id| (self.params)(id),
                )
                .map_err(|error| error.to_string())?
        };
        let sample_rate = opened.info.sample_rate;
        let channels = opened.info.channels as usize;
        loop {
            let block = opened
                .instance
                .decode(DECODE_FRAMES)
                .map_err(|error| error.to_string())?;
            if block.is_empty() {
                return Ok(());
            }
            let going_on = take(Audio {
                sample_rate,
                channels,
                block: &block,
            });
            if !going_on {
                return Ok(());
            }
        }
    }
}

/// What the worker tells whoever started it.
#[derive(Debug, Clone, PartialEq)]
pub enum MeasureEvent {
    /// How far measuring has come. Told at most once in
    /// [`PROGRESS_EVERY`] while it goes on, and once more when nothing is
    /// left to measure.
    Progress(Progress),
    /// A track could not be decoded to its end. It is not tried again
    /// until its file changes, so this is told once for it.
    Failed { track: TrackRef, reason: String },
}

/// What the worker is told from outside, and reads between and during
/// files.
struct Orders {
    /// Whether to measure at all.
    running: AtomicBool,
    /// Set when the [`Measurer`] is dropped.
    gone: AtomicBool,
    /// The pieces to take before any other.
    first: Mutex<Vec<(ItemKey, u32)>>,
}

impl Orders {
    fn to_go_on(&self) -> bool {
        self.running.load(Relaxed) && !self.gone.load(Relaxed)
    }
}

/// The worker that measures, as whoever started it holds it. Dropping it
/// stops the work at the block it is at.
pub struct Measurer {
    orders: Arc<Orders>,
    wake: Sender<()>,
}

impl Drop for Measurer {
    fn drop(&mut self) {
        self.orders.gone.store(true, Relaxed);
        let _ = self.wake.send(());
    }
}

impl Measurer {
    /// Starts the worker, which does nothing until it is set running. It
    /// decodes through `audio`, reads through `tags` those tracks about to
    /// be played that the database does not know, writes through
    /// `database` and reports to `events`.
    pub fn start(
        audio: Arc<dyn AudioSource>,
        tags: Arc<dyn TagSource>,
        database: Arc<Writer>,
        events: impl Fn(MeasureEvent) + Send + 'static,
    ) -> Self {
        let orders = Arc::new(Orders {
            running: AtomicBool::new(false),
            gone: AtomicBool::new(false),
            first: Mutex::new(Vec::new()),
        });
        let (wake, woken) = mpsc::channel();
        let worker = Worker {
            orders: Arc::clone(&orders),
            woken,
            audio,
            tags,
            database,
            events: Box::new(events),
            reader: None,
            next_report: None,
            first: Vec::new(),
            batch: VecDeque::new(),
            sent: HashSet::new(),
        };
        // Ends when the Measurer, and with it the sender, is dropped.
        let _worker = thread::Builder::new()
            .name("library-measure".into())
            .spawn(move || {
                // It gives way to everything else there is to do. Where
                // the system refuses, it measures at the usual priority.
                let _ = set_current_thread_priority(ThreadPriority::Min);
                worker.run();
            });
        Self { orders, wake }
    }

    /// Sets whether tracks are measured. Set not to, the worker stops at
    /// the block it is at, and what it had of that file is dropped.
    pub fn set_running(&self, running: bool) {
        self.orders.running.store(running, Relaxed);
        let _ = self.wake.send(());
    }

    /// Names the tracks that are about to be played. They are measured
    /// before any other, in this order.
    pub fn about_to_play(&self, tracks: &[TrackRef]) {
        let pieces = tracks
            .iter()
            .map(|track| (local::item(&track.path), track.subsong))
            .collect();
        *self
            .orders
            .first
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = pieces;
        let _ = self.wake.send(());
    }

    /// Tells the worker that there may be tracks to measure that there
    /// were not: the library has changed.
    pub fn look_again(&self) {
        let _ = self.wake.send(());
    }

    /// Something to send to that does what [`Measurer::look_again`] does,
    /// for whoever cannot hold the worker itself. Sending to it after the
    /// worker has gone does nothing.
    pub fn waker(&self) -> Sender<()> {
        self.wake.clone()
    }
}

/// What measuring one track came to.
enum Outcome {
    Measured(Measured),
    Failed(String),
    /// The worker was told to stop before the track's end.
    Stopped,
}

struct Worker {
    orders: Arc<Orders>,
    woken: Receiver<()>,
    audio: Arc<dyn AudioSource>,
    tags: Arc<dyn TagSource>,
    database: Arc<Writer>,
    events: Box<dyn Fn(MeasureEvent) + Send>,
    reader: Option<Reader>,
    /// Before when progress is not reported again.
    next_report: Option<Instant>,
    /// The pieces to take first, as they were when the worker last made
    /// sure that the database knows them.
    first: Vec<(ItemKey, u32)>,
    /// The pieces to measure next, as the database gave them. Forgotten
    /// when the worker is woken, since it may be told of others.
    batch: VecDeque<Piece>,
    /// The pieces whose measurements were sent to be written since the
    /// worker was last woken. One that the database still asks for was not
    /// written, and measuring it again would go on for ever.
    sent: HashSet<Piece>,
}

impl Worker {
    fn run(mut self) {
        loop {
            if self.orders.gone.load(Relaxed) {
                return;
            }
            let waits = if self.orders.running.load(Relaxed) {
                self.measure_next()
            } else {
                Wait::UntilWoken
            };
            match waits {
                Wait::No => {}
                Wait::UntilWoken => {
                    if self.woken.recv().is_err() {
                        return;
                    }
                }
                Wait::AWhile => {
                    if self.woken.recv_timeout(ASK_AGAIN_AFTER)
                        == Err(RecvTimeoutError::Disconnected)
                    {
                        return;
                    }
                }
            }
            // One look at the database answers however many times the
            // worker was woken.
            let mut woken = !matches!(waits, Wait::No);
            while self.woken.try_recv().is_ok() {
                woken = true;
            }
            if woken {
                self.batch.clear();
                self.sent.clear();
            }
        }
    }

    /// Measures the piece that is next, and says what to wait for before
    /// the one after.
    fn measure_next(&mut self) -> Wait {
        if self.batch.is_empty() {
            let first = self
                .orders
                .first
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if first != self.first {
                if !self.make_known(&first) {
                    return Wait::AWhile;
                }
                self.first.clone_from(&first);
            }
            let Some(pieces) = self.ask(|reader| reader.to_measure(METHOD, &first, BATCH)) else {
                return Wait::AWhile;
            };
            let sent = &self.sent;
            self.batch = pieces
                .into_iter()
                .filter(|piece| !sent.contains(piece))
                .collect();
        }
        let Some(piece) = self.batch.pop_front() else {
            self.report_progress();
            return Wait::UntilWoken;
        };
        let track = TrackRef {
            path: local::file(&piece.item),
            subsong: piece.subsong,
        };
        let measured = match self.measure(&piece.item, &track) {
            Outcome::Stopped => return Wait::No,
            Outcome::Measured(measured) => Some(measured),
            Outcome::Failed(reason) => {
                (self.events)(MeasureEvent::Failed { track, reason });
                None
            }
        };
        self.database.change(Change::Measured(
            piece.clone(),
            Measuring {
                method: METHOD,
                measured,
            },
        ));
        // The next question is asked of what this has been written into.
        self.database.flush();
        self.sent.insert(piece);
        if self.next_report.is_none_or(|next| Instant::now() >= next) {
            self.report_progress();
        }
        Wait::No
    }

    /// Has the tags read of those of these pieces that the database does
    /// not know as they are now: a file played from outside the music
    /// folders is in no scan. `false` when the database cannot be asked.
    fn make_known(&mut self, pieces: &[(ItemKey, u32)]) -> bool {
        for (item, subsong) in pieces {
            let track = TrackRef {
                path: local::file(item),
                subsong: *subsong,
            };
            let Some(known) = self.ask(|reader| reader.stored(item, *subsong)) else {
                return false;
            };
            // A file that is not there cannot be measured either.
            let Ok(stamp) = local::stamp_of(&track.path) else {
                continue;
            };
            if known.is_some_and(|known| known.stamp == stamp) {
                continue;
            }
            self.database.store(Stored {
                item: item.clone(),
                root: None,
                subsong: *subsong,
                stamp,
                outcome: self
                    .tags
                    .metadata(&track)
                    .map(|raw| TrackMetadata::from_decoder(&raw.tags, &raw.facts)),
            });
        }
        self.database.flush();
        true
    }

    /// Decodes a track to its end and measures it.
    fn measure(&self, item: &ItemKey, track: &TrackRef) -> Outcome {
        if item.source != local::NAME {
            // Only files on this machine are decoded whole to be measured.
            return Outcome::Failed("it is not a file on this machine".into());
        }
        let mut meter = None;
        let mut stopped = false;
        let decoded = self.audio.decode(track, &mut |audio| {
            if !self.orders.to_go_on() {
                stopped = true;
                return false;
            }
            meter
                .get_or_insert_with(|| Meter::new(audio.sample_rate, audio.channels))
                .push(audio.block);
            true
        });
        if stopped {
            return Outcome::Stopped;
        }
        if let Err(reason) = decoded {
            return Outcome::Failed(reason);
        }
        // A track with no audio at all is measured as silence is.
        let measurement = meter.unwrap_or_else(|| Meter::new(48_000, 2)).finish();
        Outcome::Measured(Measured {
            loudness: measurement.loudness,
            peak: measurement.peak,
            counts: measurement.counts,
        })
    }

    fn report_progress(&mut self) {
        let asked = Instant::now();
        if let Some(progress) = self.ask(|reader| reader.measuring_progress(METHOD)) {
            (self.events)(MeasureEvent::Progress(progress));
            let took = asked.elapsed();
            self.next_report =
                Some(Instant::now() + PROGRESS_EVERY.max(took.saturating_mul(PROGRESS_SHARE)));
        }
    }

    /// Asks the database something. `None` when it could not be asked: it
    /// is not there yet, or has been replaced. It is opened again for the
    /// next question.
    fn ask<T>(
        &mut self,
        question: impl FnOnce(&Reader) -> Result<T, crate::database::DatabaseError>,
    ) -> Option<T> {
        if self.reader.is_none() {
            self.reader = Reader::open(self.database.path()).ok();
        }
        let answer = question(self.reader.as_ref()?).ok();
        if answer.is_none() {
            self.reader = None;
        }
        answer
    }
}

/// What the worker waits for before it looks for the next piece.
enum Wait {
    No,
    /// Something to change: it is set running, told of tracks about to be
    /// played, or told to look again.
    UntilWoken,
    /// As [`Wait::UntilWoken`], but no longer than [`ASK_AGAIN_AFTER`].
    AWhile,
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    use tempfile::TempDir;

    use super::*;
    use crate::database::tests::read;
    use crate::database::{FILE_NAME, RootKey};
    use crate::source::Stamp;
    use crate::tags::{RawMetadata, RawPicture};

    const WAIT: Duration = Duration::from_secs(20);
    const FOLDER: &str = "/music/album";

    /// What the made-up decoder does with a track.
    #[derive(Clone)]
    enum Gives {
        /// Two seconds of a tone at this level, in decibels below full
        /// scale.
        Tone(f64),
        /// Half of such a tone, and then this error.
        Fails(&'static str),
        /// Such a tone, waiting half way until the test lets it go on.
        Held(f64),
    }

    /// A decoder of made-up audio: what it gives is looked up by the
    /// file's name and the piece.
    struct MadeUp {
        gives: HashMap<(String, u32), Gives>,
        /// The tracks it was asked to decode, in order.
        asked: Mutex<Vec<(String, u32)>>,
        /// Told when a held track is half way.
        half_way: Sender<()>,
        /// Answered when a held track may go on.
        release: Mutex<Receiver<()>>,
        /// Told when a decode ends: whether it was stopped before its end.
        ended: Sender<bool>,
    }

    /// One block, a tenth of a second, of the tone at `level`, from
    /// `frame` on.
    fn block(level: f64, frame: usize) -> Vec<f32> {
        let peak = 10_f64.powf(level / 20.0);
        (frame..frame + 4800)
            .map(|frame| (peak * (frame as f64 * 0.13).sin()) as f32)
            .collect()
    }

    /// What two seconds of the tone at `level` measure.
    fn tone_measured(level: f64) -> Measured {
        let mut meter = Meter::new(48_000, 1);
        for part in 0..20 {
            meter.push(&block(level, part * 4800));
        }
        let measurement = meter.finish();
        Measured {
            loudness: measurement.loudness,
            peak: measurement.peak,
            counts: measurement.counts,
        }
    }

    impl AudioSource for MadeUp {
        fn decode(
            &self,
            track: &TrackRef,
            take: &mut dyn FnMut(Audio<'_>) -> bool,
        ) -> Result<(), String> {
            let name = track
                .path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let key = (name, track.subsong);
            self.asked.lock().unwrap().push(key.clone());
            let gives = self.gives.get(&key).cloned().unwrap_or(Gives::Tone(-20.0));
            let level = match gives {
                Gives::Tone(level) | Gives::Held(level) => level,
                Gives::Fails(_) => -20.0,
            };
            for part in 0..20 {
                if part == 10 {
                    match gives {
                        Gives::Fails(reason) => {
                            let _ = self.ended.send(false);
                            return Err(reason.into());
                        }
                        Gives::Held(_) => {
                            let _ = self.half_way.send(());
                            let _ = self.release.lock().unwrap().recv();
                        }
                        Gives::Tone(_) => {}
                    }
                }
                let going_on = take(Audio {
                    sample_rate: 48_000,
                    channels: 1,
                    block: &block(level, part * 4800),
                });
                if !going_on {
                    let _ = self.ended.send(true);
                    return Ok(());
                }
            }
            let _ = self.ended.send(false);
            Ok(())
        }
    }

    /// A source of tags for files that have a title and nothing else.
    struct Titles;

    impl TagSource for Titles {
        fn metadata(&self, _track: &TrackRef) -> Result<RawMetadata, String> {
            Ok(RawMetadata {
                tags: vec![("title".into(), "Untitled".into())],
                ..RawMetadata::default()
            })
        }

        fn pictures(&self, _track: &TrackRef) -> Result<Vec<RawPicture>, String> {
            Ok(Vec::new())
        }
    }

    /// A library in a database, a made-up decoder and the worker over
    /// them.
    struct Rig {
        folder: TempDir,
        database: Arc<Writer>,
        decoder: Arc<MadeUp>,
        measurer: Measurer,
        events: Receiver<MeasureEvent>,
        half_way: Receiver<()>,
        release: Sender<()>,
        ended: Receiver<bool>,
    }

    fn item_key(name: &str) -> ItemKey {
        local::item(&track(name).path)
    }

    fn root() -> RootKey {
        let key = item_key("any.flac");
        RootKey {
            source: key.source,
            container: key.container,
        }
    }

    /// A piece of a file of the library, with no ReplayGain tags.
    fn piece(name: &str, subsong: u32) -> Stored {
        let mut record = read(&format!("{FOLDER}/{name}"));
        record.item = item_key(name);
        record.root = Some(root());
        record.subsong = subsong;
        if let Ok(metadata) = &mut record.outcome {
            metadata.replay_gain = Default::default();
        }
        record
    }

    fn track(name: &str) -> TrackRef {
        TrackRef::file(Path::new(FOLDER).join(name))
    }

    /// Starts the worker, not running, over a library of these files, each
    /// of one piece, which came to it in this order.
    fn rig(files: &[&str], gives: &[(&str, Gives)]) -> Rig {
        let pieces: Vec<Stored> = files.iter().map(|name| piece(name, 0)).collect();
        rig_of(&pieces, gives)
    }

    fn rig_of(pieces: &[Stored], gives: &[(&str, Gives)]) -> Rig {
        let folder = TempDir::new().unwrap();
        let database = Arc::new(Writer::start(folder.path().join(FILE_NAME), |_| {}));
        database.change(Change::Roots(vec![root()]));
        for piece in pieces {
            database.store(piece.clone());
        }
        database.flush();
        let (half_way_in, half_way) = mpsc::channel();
        let (release, release_out) = mpsc::channel();
        let (ended_in, ended) = mpsc::channel();
        let decoder = Arc::new(MadeUp {
            gives: gives
                .iter()
                .map(|(name, gives)| (((*name).to_owned(), 0), gives.clone()))
                .collect(),
            asked: Mutex::new(Vec::new()),
            half_way: half_way_in,
            release: Mutex::new(release_out),
            ended: ended_in,
        });
        let (events_in, events) = mpsc::channel();
        let measurer = Measurer::start(
            Arc::clone(&decoder) as Arc<dyn AudioSource>,
            Arc::new(Titles),
            Arc::clone(&database),
            move |event| {
                let _ = events_in.send(event);
            },
        );
        Rig {
            folder,
            database,
            decoder,
            measurer,
            events,
            half_way,
            release,
            ended,
        }
    }

    impl Rig {
        /// Waits until the worker reports that it has measured, or tried,
        /// `all` tracks of `all`, and returns what it reported until then.
        fn until_all_of(&self, all: u64) -> Vec<MeasureEvent> {
            let mut events = Vec::new();
            loop {
                let event = self
                    .events
                    .recv_timeout(WAIT)
                    .expect("the worker reports within the wait");
                let done = event
                    == MeasureEvent::Progress(Progress {
                        measured: all,
                        of: all,
                    });
                events.push(event);
                if done {
                    return events;
                }
            }
        }

        /// The names of the files the decoder was asked for, in order.
        fn asked(&self) -> Vec<String> {
            self.decoder
                .asked
                .lock()
                .unwrap()
                .iter()
                .map(|(name, _)| name.clone())
                .collect()
        }

        fn measuring(&self, name: &str, subsong: u32) -> Option<Measuring> {
            Reader::open(self.database.path())
                .unwrap()
                .measuring(&item_key(name), subsong)
                .unwrap()
        }

        /// The names of the files still to be measured, in order.
        fn left(&self) -> Vec<PathBuf> {
            Reader::open(self.database.path())
                .unwrap()
                .to_measure(METHOD, &[], 100)
                .unwrap()
                .iter()
                .map(|piece| PathBuf::from(local::file(&piece.item).file_name().unwrap()))
                .collect()
        }
    }

    // nornheim: SOFT-107/AC1
    #[test]
    fn file_is_decoded_to_its_end_and_what_it_measures_is_written() {
        let rig = rig(&["a.flac"], &[("a.flac", Gives::Tone(-14.0))]);

        rig.measurer.set_running(true);
        rig.until_all_of(1);

        assert_eq!(
            rig.measuring("a.flac", 0),
            Some(Measuring {
                method: METHOD,
                measured: Some(tone_measured(-14.0))
            })
        );
    }

    // nornheim: SOFT-107/AC1
    #[test]
    fn files_of_the_library_are_measured_the_newest_first() {
        let rig = rig(&["a.flac", "b.flac", "c.flac"], &[]);

        rig.measurer.set_running(true);
        rig.until_all_of(3);

        assert_eq!(rig.asked(), ["c.flac", "b.flac", "a.flac"]);
    }

    // nornheim: SOFT-107/AC2
    #[test]
    fn tracks_named_as_about_to_be_played_are_measured_before_the_others() {
        let rig = rig(&["a.flac", "b.flac", "c.flac", "d.flac"], &[]);

        rig.measurer
            .about_to_play(&[track("b.flac"), track("a.flac")]);
        rig.measurer.set_running(true);
        rig.until_all_of(4);

        assert_eq!(rig.asked(), ["b.flac", "a.flac", "d.flac", "c.flac"]);
    }

    // nornheim: SOFT-107/AC3
    #[test]
    fn pass_that_is_stopped_has_kept_what_it_measured_and_leaves_the_rest_to_be_measured() {
        let rig = rig(
            &["a.flac", "b.flac", "c.flac"],
            &[("b.flac", Gives::Held(-20.0))],
        );
        rig.measurer.set_running(true);
        rig.half_way.recv_timeout(WAIT).unwrap();

        // The worker is half way through the second file when it is
        // stopped.
        rig.measurer.set_running(false);
        rig.release.send(()).unwrap();
        while !rig.ended.recv_timeout(WAIT).unwrap() {}

        assert_eq!(
            (rig.measuring("c.flac", 0).is_some(), rig.left()),
            (true, vec![PathBuf::from("b.flac"), PathBuf::from("a.flac")])
        );
    }

    // nornheim: SOFT-107/AC3
    #[test]
    fn pass_after_one_that_was_stopped_starts_with_the_file_the_other_stopped_in() {
        let rig = rig(
            &["a.flac", "b.flac", "c.flac"],
            &[("b.flac", Gives::Held(-20.0))],
        );
        rig.measurer.set_running(true);
        rig.half_way.recv_timeout(WAIT).unwrap();
        rig.measurer.set_running(false);
        rig.release.send(()).unwrap();
        while !rig.ended.recv_timeout(WAIT).unwrap() {}

        rig.measurer.set_running(true);
        rig.half_way.recv_timeout(WAIT).unwrap();
        rig.release.send(()).unwrap();
        rig.until_all_of(3);

        assert_eq!(rig.asked(), ["c.flac", "b.flac", "b.flac", "a.flac"]);
    }

    // nornheim: SOFT-107/AC4
    #[test]
    fn file_whose_decoding_fails_part_way_is_marked_as_tried_with_nothing_measured() {
        let rig = rig(
            &["a.flac"],
            &[("a.flac", Gives::Fails("the data is damaged"))],
        );

        rig.measurer.set_running(true);
        rig.until_all_of(1);

        assert_eq!(
            rig.measuring("a.flac", 0),
            Some(Measuring {
                method: METHOD,
                measured: None
            })
        );
    }

    // nornheim: SOFT-107/AC4
    #[test]
    fn file_whose_decoding_fails_is_reported_once_with_the_reason() {
        let rig = rig(
            &["a.flac", "b.flac"],
            &[("b.flac", Gives::Fails("the data is damaged"))],
        );

        rig.measurer.set_running(true);
        let failures: Vec<MeasureEvent> = rig
            .until_all_of(2)
            .into_iter()
            .filter(|event| matches!(event, MeasureEvent::Failed { .. }))
            .collect();

        assert_eq!(
            failures,
            [MeasureEvent::Failed {
                track: track("b.flac"),
                reason: "the data is damaged".into()
            }]
        );
    }

    // nornheim: SOFT-107/AC4
    #[test]
    fn pass_goes_on_with_the_next_file_after_one_whose_decoding_fails() {
        let rig = rig(
            &["a.flac", "b.flac"],
            &[
                ("b.flac", Gives::Fails("the data is damaged")),
                ("a.flac", Gives::Tone(-9.0)),
            ],
        );

        rig.measurer.set_running(true);
        rig.until_all_of(2);

        assert_eq!(
            rig.measuring("a.flac", 0),
            Some(Measuring {
                method: METHOD,
                measured: Some(tone_measured(-9.0))
            })
        );
    }

    // nornheim: SOFT-107/AC5
    #[test]
    fn file_with_several_pieces_has_each_of_them_measured() {
        let rig = rig_of(&[piece("tunes.mod", 0), piece("tunes.mod", 1)], &[]);

        rig.measurer.set_running(true);
        rig.until_all_of(2);

        assert_eq!(
            *rig.decoder.asked.lock().unwrap(),
            [("tunes.mod".to_owned(), 0), ("tunes.mod".to_owned(), 1)]
        );
    }

    // nornheim: SOFT-107/AC7
    #[test]
    fn worker_that_is_told_of_tracks_before_it_is_set_running_measures_once_it_is() {
        let rig = rig(&["a.flac"], &[]);
        rig.measurer.about_to_play(&[track("a.flac")]);
        rig.measurer.look_again();

        rig.measurer.set_running(true);
        rig.until_all_of(1);

        assert_eq!(rig.asked(), ["a.flac"]);
    }

    // nornheim: SOFT-107/AC7
    #[test]
    fn file_that_comes_to_the_library_after_a_pass_is_measured_when_the_worker_looks_again() {
        let rig = rig(&["a.flac"], &[]);
        rig.measurer.set_running(true);
        rig.until_all_of(1);

        rig.database.store(piece("b.flac", 0));
        rig.database.flush();
        rig.measurer.look_again();
        rig.until_all_of(2);

        assert_eq!(rig.asked(), ["a.flac", "b.flac"]);
    }

    // nornheim: SOFT-107/AC9
    #[test]
    fn progress_is_told_no_more_often_than_four_times_a_second_and_once_at_the_end() {
        let names: Vec<String> = (0..40).map(|number| format!("{number:02}.flac")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let rig = rig(&names, &[]);
        let started = Instant::now();

        rig.measurer.set_running(true);
        let told = rig.until_all_of(40).len();

        // One at the start, one for each quarter of a second, and the one
        // at the end.
        let most = 2 + (started.elapsed().as_millis() / PROGRESS_EVERY.as_millis()) as usize;
        assert!(
            told <= most,
            "progress was told {told} times in {:?}",
            started.elapsed()
        );
    }

    // nornheim: SOFT-107/AC2
    #[test]
    fn track_about_to_be_played_that_the_library_has_not_read_is_read_and_measured() {
        let rig = rig(&[], &[("new.flac", Gives::Tone(-14.0))]);
        let path = rig.folder.path().join("new.flac");
        std::fs::write(&path, b"audio").unwrap();

        rig.measurer.about_to_play(&[TrackRef::file(&path)]);
        rig.measurer.set_running(true);
        // It is under no music folder, so it is not counted.
        rig.until_all_of(0);

        assert_eq!(
            Reader::open(rig.database.path())
                .unwrap()
                .measuring(&local::item(&path), 0),
            Ok(Some(Measuring {
                method: METHOD,
                measured: Some(tone_measured(-14.0))
            }))
        );
    }

    // nornheim: SOFT-106/AC2
    #[test]
    fn file_that_changes_after_it_was_measured_is_measured_again() {
        let rig = rig(&["a.flac"], &[]);
        rig.measurer.set_running(true);
        rig.ended.recv_timeout(WAIT).unwrap();

        rig.database.store(Stored {
            stamp: Stamp(b"as it is now".to_vec()),
            ..piece("a.flac", 0)
        });
        rig.database.flush();
        rig.measurer.look_again();
        rig.ended.recv_timeout(WAIT).unwrap();

        assert_eq!(rig.asked(), ["a.flac", "a.flac"]);
    }
}
